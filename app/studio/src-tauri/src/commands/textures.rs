//! 贴图工坊：坦克贴图替换与痛车 mod 生成。
//!
//! 读取 `Data/3d/Tanks` 下的 `.dvpl` 贴图（内部为 DDS 或 PVR3 容器），
//! 把用户导入的 PNG 重新编码成游戏接受的格式，再用 DVPL 外壳写回。
//! 写盘前自动备份原文件。
//!
//! 已验证的游戏格式（WOTB 11.21 Steam 版）：
//! - 漫反射 `images/<坦克>.dx11.dds`：DDS `DXT5`（BC3），2048×2048，12 级 mip
//! - 法线 `images/<坦克>_NM.dx11.dds`：`DXT1`（BC1）
//! - PBR `images_pbr/<前缀>_<坦克>_BC|_NM|_RM|_MASK|_MISC.dx11.dds`：`DX10`/`DXT5`/`DXT1`/`DXT3`
//! - 迷彩遮罩 `CamouflageMasks/<前缀>_<坦克>_CM.dx11.pvr`：PVR3，8bpp 未压缩灰度
//!
//! 低画质走 `images/`，高画质走 `images_pbr/`；要全画质生效需同时替换两边的槽位。

use anyhow::{anyhow, bail, Context, Result};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use image::imageops::FilterType;
use image::RgbaImage;
use serde::Serialize;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use texpresso::{Format as TxFormat, Params as TxParams};

const DDS_MAGIC: &[u8; 4] = b"DDS ";
const PVR_MAGIC: &[u8; 4] = b"PVR\x03";
const DDPF_FOURCC: u32 = 0x4;
const DDSCAPS_COMPLEX: u32 = 0x8;
const DDSCAPS_TEXTURE: u32 = 0x1000;
const DDSCAPS_MIPMAP: u32 = 0x400000;
const DXGI_BC1_UNORM: u32 = 71;
const DXGI_BC1_UNORM_SRGB: u32 = 72;
const DXGI_BC3_UNORM: u32 = 77;
const DXGI_BC3_UNORM_SRGB: u32 = 78;

/// PVR3 的未压缩格式枚举（DAVA 用 8bpp 单通道像素存迷彩遮罩）。
const PVR3_FORMAT_UNCOMPRESSED: u32 = 97;

/// 漫反射主贴图（默认替换槽位）。
pub const SLOT_DIFFUSE: &str = "diffuse";
/// 默认画质的法线。
pub const SLOT_NORMAL: &str = "normal";
/// PBR 基色（高画质）。
pub const SLOT_PBR_BASE: &str = "pbr_base";
/// PBR 法线。
pub const SLOT_PBR_NORMAL: &str = "pbr_normal";
/// PBR 粗糙度/金属度。
pub const SLOT_PBR_RM: &str = "pbr_rm";
/// PBR 遮罩。
pub const SLOT_PBR_MASK: &str = "pbr_mask";
/// PBR 杂项。
pub const SLOT_PBR_MISC: &str = "pbr_misc";
/// 迷彩遮罩（PVR）。
pub const SLOT_CAMO: &str = "camo";

const PREVIEW_MAX: u32 = 256;
/// Generated textures and decoded source images stay within these limits to
/// avoid integer overflow and multi-hundred-megabyte allocations on corrupt or
/// hostile inputs.
const MAX_TEXTURE_SIDE: u32 = 4096;
const MAX_TEXTURE_PIXELS: u64 = 4096 * 4096;
const MAX_SOURCE_IMAGE_BYTES: u64 = 64 * 1024 * 1024;

fn validate_dimensions(width: u32, height: u32) -> Result<()> {
    if width == 0 || height == 0 {
        bail!("图片尺寸为空");
    }
    if width > MAX_TEXTURE_SIDE || height > MAX_TEXTURE_SIDE {
        bail!("图片尺寸 {width}×{height} 超过上限 {MAX_TEXTURE_SIDE}×{MAX_TEXTURE_SIDE}");
    }
    if (width as u64) * (height as u64) > MAX_TEXTURE_PIXELS {
        bail!("图片像素数超过上限");
    }
    Ok(())
}

fn validate_output_size(size: Option<u32>) -> Result<()> {
    if let Some(value) = size {
        if !(4..=MAX_TEXTURE_SIDE).contains(&value) || !value.is_power_of_two() {
            bail!("输出尺寸必须是 4 到 {MAX_TEXTURE_SIDE} 之间的 2 的幂");
        }
    }
    Ok(())
}

#[derive(Serialize, Clone)]
pub struct TankDto {
    pub path: String,
    pub name: String,
    pub nation: String,
}

#[derive(Serialize, Clone)]
pub struct SlotDto {
    pub slot: String,
    pub label: String,
    pub rel_path: String,
    /// "dds" 或 "pvr"
    pub kind: String,
    pub width: u32,
    pub height: u32,
    pub mips: u32,
    pub format: String,
    pub size: u64,
    pub modified: bool,
}

#[derive(Serialize, Clone)]
pub struct BackupDto {
    pub rel_path: String,
    pub backup_rel: String,
    pub size: u64,
    pub stamp: u64,
    pub seq: u32,
}

#[derive(Serialize, Clone)]
pub struct AppliedSlot {
    pub slot: String,
    pub rel_path: String,
    pub bytes: u64,
    pub width: u32,
    pub height: u32,
}

#[derive(Serialize, Clone)]
pub struct ApplyResult {
    pub applied: Vec<AppliedSlot>,
    pub backups: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DdsFormat {
    Bc1,
    Bc1Srgb,
    Bc2,
    Bc3,
    Bc3Srgb,
}

impl DdsFormat {
    fn tx(self) -> TxFormat {
        match self {
            DdsFormat::Bc1 | DdsFormat::Bc1Srgb => TxFormat::Bc1,
            DdsFormat::Bc2 => TxFormat::Bc2,
            DdsFormat::Bc3 | DdsFormat::Bc3Srgb => TxFormat::Bc3,
        }
    }

    fn label(self) -> &'static str {
        match self {
            DdsFormat::Bc1 => "BC1/DXT1",
            DdsFormat::Bc1Srgb => "BC1_SRGB",
            DdsFormat::Bc2 => "BC2/DXT3",
            DdsFormat::Bc3 => "BC3/DXT5",
            DdsFormat::Bc3Srgb => "BC3_SRGB",
        }
    }

    fn fourcc(self) -> &'static [u8; 4] {
        match self {
            DdsFormat::Bc1 => b"DXT1",
            DdsFormat::Bc2 => b"DXT3",
            DdsFormat::Bc3 => b"DXT5",
            DdsFormat::Bc1Srgb | DdsFormat::Bc3Srgb => b"DX10",
        }
    }

    fn header_len(self) -> usize {
        match self {
            DdsFormat::Bc1Srgb | DdsFormat::Bc3Srgb => 148,
            _ => 128,
        }
    }

    fn block_bytes(self) -> u32 {
        match self {
            DdsFormat::Bc1 | DdsFormat::Bc1Srgb => 8,
            _ => 16,
        }
    }
}

#[derive(Debug)]
struct DdsInfo {
    width: u32,
    height: u32,
    mips: u32,
    format: DdsFormat,
    header_len: usize,
}

struct PvrInfo {
    width: u32,
    height: u32,
    mips: u32,
    /// 原始 52 字节头（替换时尽量保留）。
    header: Vec<u8>,
    /// 原始元数据块（含 PVRTexTool 的 CRC_ 块，原样保留）。
    meta: Vec<u8>,
    /// 8bpp 单通道像素 + mip 链。
    pixels: Vec<u8>,
}

fn data_dir(root: &str) -> PathBuf {
    Path::new(root).join("Data")
}

fn sanitize_tank(tank: &str) -> Result<String> {
    let t = tank.trim().replace('\\', "/");
    if !t.starts_with("3d/Tanks/") || t.contains("..") {
        bail!("无效的坦克路径: {tank}");
    }
    Ok(t)
}

/// 允许 `3d/Tanks/...` 与 `China/images/...`（相对 3d/Tanks）两种写法。
fn sanitize_rel(rel: &str) -> Result<String> {
    let r = rel.trim().replace('\\', "/");
    if r.starts_with('/') || r.contains("..") {
        bail!("无效的资源路径: {rel}");
    }
    if r.starts_with("3d/Tanks/") {
        Ok(r)
    } else {
        Ok(format!("3d/Tanks/{r}"))
    }
}

fn slot_label(slot: &str) -> String {
    match slot {
        SLOT_DIFFUSE => "漫反射（主贴图）".to_string(),
        SLOT_NORMAL => "法线贴图".to_string(),
        SLOT_PBR_BASE => "PBR 基色（高画质）".to_string(),
        SLOT_PBR_NORMAL => "PBR 法线".to_string(),
        SLOT_PBR_RM => "PBR 粗糙/金属度".to_string(),
        SLOT_PBR_MASK => "PBR 遮罩".to_string(),
        SLOT_PBR_MISC => "PBR 杂项".to_string(),
        SLOT_CAMO => "迷彩遮罩（PVR）".to_string(),
        other => other.to_string(),
    }
}

fn read_dvpl(path: &Path) -> Result<Vec<u8>> {
    let bytes = fs::read(path).with_context(|| format!("无法读取 {}", path.display()))?;
    dvpl::unpack(&bytes).with_context(|| format!("无法解包 {}", path.display()))
}

fn parse_dds(data: &[u8]) -> Result<DdsInfo> {
    if data.len() < 128 || &data[0..4] != DDS_MAGIC {
        bail!("不是 DDS 文件");
    }
    let height = u32::from_le_bytes(data[12..16].try_into().unwrap());
    let width = u32::from_le_bytes(data[16..20].try_into().unwrap());
    let mips = u32::from_le_bytes(data[28..32].try_into().unwrap()).max(1);
    let fourcc = &data[84..88];
    let (format, header_len) = match fourcc {
        b"DXT1" => (DdsFormat::Bc1, 128),
        b"DXT3" => (DdsFormat::Bc2, 128),
        b"DXT5" => (DdsFormat::Bc3, 128),
        b"DX10" => {
            if data.len() < 148 {
                bail!("DX10 DDS 头不完整");
            }
            let dxgi = u32::from_le_bytes(data[128..132].try_into().unwrap());
            match dxgi {
                DXGI_BC1_UNORM => (DdsFormat::Bc1, 148),
                DXGI_BC1_UNORM_SRGB => (DdsFormat::Bc1Srgb, 148),
                DXGI_BC3_UNORM => (DdsFormat::Bc3, 148),
                DXGI_BC3_UNORM_SRGB => (DdsFormat::Bc3Srgb, 148),
                other => bail!("不支持的 DXGI 格式 {other}"),
            }
        }
        other => bail!("不支持的 DDS 压缩格式 {}", String::from_utf8_lossy(other)),
    };
    validate_dimensions(width, height)?;
    Ok(DdsInfo { width, height, mips, format, header_len })
}

fn parse_pvr(data: &[u8]) -> Result<PvrInfo> {
    if data.len() < 52 || &data[0..4] != PVR_MAGIC {
        bail!("不是 PVR3 文件");
    }
    let height = u32::from_le_bytes(data[24..28].try_into().unwrap());
    let width = u32::from_le_bytes(data[28..32].try_into().unwrap());
    validate_dimensions(width, height)?;
    let fmt_lo = u32::from_le_bytes(data[8..12].try_into().unwrap());
    if fmt_lo != PVR3_FORMAT_UNCOMPRESSED {
        bail!("不支持的 PVR 像素格式 {fmt_lo}（目前只支持 8bpp 未压缩迷彩遮罩）");
    }
    let mips = u32::from_le_bytes(data[44..48].try_into().unwrap()).max(1);
    let meta_len = u32::from_le_bytes(data[48..52].try_into().unwrap()) as usize;
    let meta_end = 52usize
        .checked_add(meta_len)
        .context("PVR 元数据长度溢出")?;
    if data.len() < meta_end {
        bail!("PVR 头不完整");
    }
    let pixels = data[meta_end..].to_vec();
    let mut expected: u64 = 0;
    let (mut w, mut h) = (width, height);
    loop {
        let layer = (w as u64).checked_mul(h as u64).context("PVR mip 尺寸溢出")?;
        expected = expected.checked_add(layer).context("PVR 像素总量溢出")?;
        if w <= 1 && h <= 1 {
            break;
        }
        w = (w / 2).max(1);
        h = (h / 2).max(1);
    }
    if pixels.len() as u64 != expected {
        bail!(
            "PVR 像素数据长度异常：{} != {expected}（可能不是 8bpp 未压缩格式）",
            pixels.len()
        );
    }
    Ok(PvrInfo {
        width,
        height,
        mips,
        header: data[..52].to_vec(),
        meta: data[52..meta_end].to_vec(),
        pixels,
    })
}

fn num_blocks(size: u32) -> u32 {
    size.div_ceil(4)
}

fn mip_count(mut w: u32, mut h: u32) -> u32 {
    let mut n = 1u32;
    while w > 1 || h > 1 {
        w = (w / 2).max(1);
        h = (h / 2).max(1);
        n += 1;
    }
    n
}

fn encode_level(format: DdsFormat, rgba: &[u8], w: u32, h: u32) -> Vec<u8> {
    let tx = format.tx();
    let mut out = vec![0u8; tx.compressed_size(w as usize, h as usize)];
    tx.compress(rgba, w as usize, h as usize, TxParams::default(), &mut out);
    out
}

fn build_dds(img: &RgbaImage, format: DdsFormat) -> Result<Vec<u8>> {
    let (width, height) = (img.width(), img.height());
    validate_dimensions(width, height)?;
    let mips = mip_count(width, height);

    let mut payload: Vec<u8> = Vec::new();
    let mut current = img.clone();
    loop {
        let (w, h) = (current.width(), current.height());
        payload.extend_from_slice(&encode_level(format, current.as_raw(), w, h));
        if w <= 1 && h <= 1 {
            break;
        }
        current = image::imageops::resize(&current, (w / 2).max(1), (h / 2).max(1), FilterType::Triangle);
    }

    let mut header: Vec<u8> = Vec::with_capacity(format.header_len());
    header.extend_from_slice(DDS_MAGIC);
    header.extend_from_slice(&124u32.to_le_bytes());
    let flags: u32 = 0x1 | 0x2 | 0x4 | 0x1000 | 0x20000 | 0x80000;
    header.extend_from_slice(&flags.to_le_bytes());
    header.extend_from_slice(&height.to_le_bytes());
    header.extend_from_slice(&width.to_le_bytes());
    let block = num_blocks(width) * num_blocks(height);
    header.extend_from_slice(&(block * format.block_bytes()).to_le_bytes());
    header.extend_from_slice(&0u32.to_le_bytes()); // depth
    header.extend_from_slice(&mips.to_le_bytes());
    header.extend_from_slice(&[0u8; 44]); // reserved1
    header.extend_from_slice(&32u32.to_le_bytes()); // pf.size
    header.extend_from_slice(&DDPF_FOURCC.to_le_bytes());
    header.extend_from_slice(format.fourcc());
    header.extend_from_slice(&[0u8; 20]); // rgb bit count + masks
    header.extend_from_slice(&(DDSCAPS_COMPLEX | DDSCAPS_TEXTURE | DDSCAPS_MIPMAP).to_le_bytes());
    header.extend_from_slice(&[0u8; 16]); // caps2..reserved2
    if matches!(format, DdsFormat::Bc1Srgb | DdsFormat::Bc3Srgb) {
        let dxgi = match format {
            DdsFormat::Bc1Srgb => DXGI_BC1_UNORM_SRGB,
            DdsFormat::Bc3Srgb => DXGI_BC3_UNORM_SRGB,
            _ => unreachable!(),
        };
        header.extend_from_slice(&dxgi.to_le_bytes());
        header.extend_from_slice(&3u32.to_le_bytes()); // TEXTURE2D
        header.extend_from_slice(&0u32.to_le_bytes());
        header.extend_from_slice(&1u32.to_le_bytes());
        header.extend_from_slice(&0u32.to_le_bytes());
    }

    if header.len() != format.header_len() {
        bail!("DDS 头长度错误: {} != {}", header.len(), format.header_len());
    }

    header.extend_from_slice(&payload);
    Ok(header)
}

fn decode_dds(data: &[u8]) -> Result<RgbaImage> {
    let info = parse_dds(data)?;
    let (w, h) = (info.width as usize, info.height as usize);
    let tx = info.format.tx();
    let need = tx.compressed_size(w, h);
    let bytes = data.get(info.header_len..).context("DDS 数据缺失")?;
    if bytes.len() < need {
        bail!("DDS 数据不完整: 需要 {need} 字节，实际 {}", bytes.len());
    }
    let rgba_len = w.checked_mul(h).and_then(|n| n.checked_mul(4)).context("DDS 解码大小溢出")?;
    let mut rgba = vec![0u8; rgba_len];
    tx.decompress(&bytes[..need], w, h, &mut rgba);
    RgbaImage::from_raw(info.width, info.height, rgba).context("无法构造预览图")
}

fn decode_pvr(info: &PvrInfo) -> RgbaImage {
    let (w, h) = (info.width, info.height);
    let mut rgba = vec![0u8; (w as usize) * (h as usize) * 4];
    for i in 0..(w as usize) * (h as usize) {
        let v = info.pixels.get(i).copied().unwrap_or(0);
        rgba[i * 4] = v;
        rgba[i * 4 + 1] = v;
        rgba[i * 4 + 2] = v;
        rgba[i * 4 + 3] = 255;
    }
    RgbaImage::from_raw(w, h, rgba).unwrap_or_else(|| RgbaImage::new(w, h))
}

fn to_gray(img: &RgbaImage, w: u32, h: u32) -> Vec<u8> {
    let resized = image::imageops::resize(img, w, h, FilterType::Lanczos3);
    let mut out = Vec::with_capacity((w as usize) * (h as usize));
    for pixel in resized.pixels() {
        let [r, g, b, a] = pixel.0;
        // PVR 迷彩遮罩是单通道灰度：按 alpha 加权亮度。
        let luma = (0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32) * (a as f32 / 255.0);
        out.push(luma.round().clamp(0.0, 255.0) as u8);
    }
    out
}

fn build_pvr(info: &PvrInfo, img: &RgbaImage) -> Result<Vec<u8>> {
    let (w, h) = (img.width(), img.height());
    validate_dimensions(w, h)?;
    let gray = to_gray(img, w, h);
    let mips = mip_count(w, h);

    let mut pixels: Vec<u8> = Vec::new();
    let mut current = gray;
    let (mut cw, mut ch) = (w, h);
    loop {
        pixels.extend_from_slice(&current);
        if cw <= 1 && ch <= 1 {
            break;
        }
        let nw = (cw / 2).max(1);
        let nh = (ch / 2).max(1);
        let mut next = vec![0u8; (nw as usize) * (nh as usize)];
        for y in 0..nh {
            for x in 0..nw {
                let mut sum = 0u32;
                let mut n = 0u32;
                for dy in 0..2 {
                    for dx in 0..2 {
                        let sx = (x * 2 + dx).min(cw - 1);
                        let sy = (y * 2 + dy).min(ch - 1);
                        sum += current[(sy as usize) * (cw as usize) + (sx as usize)] as u32;
                        n += 1;
                    }
                }
                next[(y as usize) * (nw as usize) + (x as usize)] = (sum / n) as u8;
            }
        }
        current = next;
        cw = nw;
        ch = nh;
    }

    let mut header = info.header.clone();
    if header.len() != 52 {
        bail!("PVR 头长度异常");
    }
    header[24..28].copy_from_slice(&h.to_le_bytes());
    header[28..32].copy_from_slice(&w.to_le_bytes());
    header[44..48].copy_from_slice(&mips.to_le_bytes());

    let mut out = header;
    out.extend_from_slice(&info.meta);
    out.extend_from_slice(&pixels);
    Ok(out)
}

fn thumbnail(img: &RgbaImage, max: u32) -> RgbaImage {
    let (w, h) = (img.width() as f32, img.height() as f32);
    let scale = (max as f32 / w.max(h)).min(1.0);
    let nw = ((w * scale).round() as u32).max(1);
    let nh = ((h * scale).round() as u32).max(1);
    image::imageops::resize(img, nw, nh, FilterType::Triangle)
}

fn collect_backups(dir: &Path, base: &Path, out: &mut Vec<BackupDto>) {
    let Ok(reader) = fs::read_dir(dir) else { return };
    for entry in reader.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_backups(&path, base, out);
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let Some((original, rest)) = name.split_once(".bak_") else { continue };
        if !original.ends_with(".dvpl") {
            continue;
        }
        let mut parts = rest.split('_');
        let Some(stamp) = parts.next().and_then(|s| s.parse::<u64>().ok()) else { continue };
        let seq = parts.next().and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
        let dir_rel = path.parent().and_then(|p| p.strip_prefix(base).ok()).map(|p| p.to_string_lossy().replace('\\', "/")).unwrap_or_default();
        let original_rel = if dir_rel.is_empty() { original.to_string() } else { format!("{dir_rel}/{original}") };
        let backup_rel = path.strip_prefix(base).map(|p| p.to_string_lossy().replace('\\', "/")).unwrap_or_default();
        out.push(BackupDto {
            rel_path: original_rel,
            backup_rel,
            size: entry.metadata().map(|m| m.len()).unwrap_or(0),
            stamp,
            seq,
        });
    }
}

fn probe_texture(full: &Path, kind: &str) -> Result<(u32, u32, u32, String)> {
    let bytes = read_dvpl(full)?;
    if kind == "pvr" {
        let info = parse_pvr(&bytes)?;
        Ok((info.width, info.height, info.mips, "PVR8".to_string()))
    } else {
        let info = parse_dds(&bytes)?;
        Ok((info.width, info.height, info.mips, info.format.label().to_string()))
    }
}

// ---------------------------------------------------------------------------
// 智能合成：把导入的图片「融合」进坦克贴图，而不是直接覆盖
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Debug)]
enum ComposeEffect {
    /// 色彩主题化：把图片色调迁移到贴图上，保留原图明暗结构。
    Color,
    /// 底纹叠加：图片铺满整张贴图后按强度混合。
    Underlay,
    /// 中央贴花：图片缩到中间 50%，边缘羽化后叠加。
    Decal,
}

#[derive(Clone, Copy)]
struct ComposeOptions {
    strength: f32,
    /// 贴花中心（0..1，相对画布宽高）。
    center_x: f32,
    center_y: f32,
    /// 贴花边长占画布短边的比例（0.05..1）。
    scale: f32,
}

fn parse_effect(effect: &str) -> Result<ComposeEffect> {
    match effect {
        "color" => Ok(ComposeEffect::Color),
        "underlay" => Ok(ComposeEffect::Underlay),
        "decal" => Ok(ComposeEffect::Decal),
        other => bail!("未知的合成效果：{other}（可用 color / underlay / decal）"),
    }
}

/// 参考图缓存：预览/应用/导出共用，拖动滑块时同一张参考图不重复解码。
fn cached_load_art(path: &str) -> Result<std::sync::Arc<RgbaImage>> {
    type CacheEntry = (PathBuf, std::time::SystemTime, u64, std::sync::Arc<RgbaImage>);
    static CACHE: std::sync::OnceLock<std::sync::Mutex<Vec<CacheEntry>>> = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(Vec::new()));
    let full = PathBuf::from(path);
    let meta = fs::metadata(&full).with_context(|| format!("无法读取 {}", full.display()))?;
    let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
    let size = meta.len();
    let lock = || cache.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(hit) = lock().iter().find(|(p, m, l, _)| *p == full && *m == mtime && *l == size) {
        return Ok(hit.3.clone());
    }
    let img = std::sync::Arc::new(load_art(path)?);
    let mut guard = lock();
    guard.retain(|(p, _, _, _)| *p != full);
    guard.push((full, mtime, size, img.clone()));
    if guard.len() > 2 {
        guard.remove(0);
    }
    Ok(img)
}

fn load_art(path: &str) -> Result<RgbaImage> {
    let meta = fs::metadata(path).map_err(|e| anyhow!("无法打开图片 {path}：{e}"))?;
    if meta.len() > MAX_SOURCE_IMAGE_BYTES {
        bail!("图片文件过大（上限 {} MiB）", MAX_SOURCE_IMAGE_BYTES / 1024 / 1024);
    }
    // Read the dimensions from the header first so a decompression bomb is
    // rejected before the decoder allocates the full RGBA buffer.
    let (width, height) = image::ImageReader::open(path)
        .map_err(|e| anyhow!("无法打开图片 {path}：{e}"))?
        .with_guessed_format()
        .map_err(|e| anyhow!("无法识别图片格式 {path}：{e}"))?
        .into_dimensions()
        .map_err(|e| anyhow!("无法读取图片尺寸 {path}：{e}"))?;
    validate_dimensions(width, height)?;
    let img = image::ImageReader::open(path)
        .map_err(|e| anyhow!("无法打开图片 {path}：{e}"))?
        .with_guessed_format()
        .map_err(|e| anyhow!("无法识别图片格式 {path}：{e}"))?
        .decode()
        .map_err(|e| anyhow!("无法解码图片 {path}：{e}"))?
        .to_rgba8();
    validate_dimensions(img.width(), img.height())?;
    Ok(img)
}

/// 色彩主题化（Reinhard 色彩迁移）：`out = (base - base_mean) / base_std * art_std + art_mean`。
/// 参考图缩放：上采样用 Triangle（Lanczos3 放大无质量优势却慢数倍），下采样保留 Lanczos3。
fn resize_art(art: &RgbaImage, w: u32, h: u32) -> RgbaImage {
    let filter = if w > art.width() || h > art.height() {
        FilterType::Triangle
    } else {
        FilterType::Lanczos3
    };
    image::imageops::resize(art, w, h, filter)
}

fn compose_color(base: &RgbaImage, art: &RgbaImage, strength: f32) -> RgbaImage {
    let (w, h) = base.dimensions();
    let art = resize_art(art, w, h);
    let mut bsum = [0f64; 3];
    let mut bsq = [0f64; 3];
    let mut asum = [0f64; 3];
    let mut asq = [0f64; 3];
    let mut weight_sum = 0f64;
    for (bp, ap) in base.pixels().zip(art.pixels()) {
        let weight = ap.0[3] as f64 / 255.0;
        if weight <= 0.0 { continue; }
        weight_sum += weight;
        for c in 0..3 {
            let b = bp.0[c] as f64 * weight;
            let a = ap.0[c] as f64 * weight;
            bsum[c] += b;
            bsq[c] += bp.0[c] as f64 * b;
            asum[c] += a;
            asq[c] += ap.0[c] as f64 * a;
        }
    }
    if weight_sum <= 1e-9 {
        // Fully transparent reference image: nothing meaningful to transfer.
        return base.clone();
    }
    let bmean = [0usize, 1, 2].map(|c| bsum[c] / weight_sum);
    let bstd = [0usize, 1, 2].map(|c| (bsq[c] / weight_sum - bmean[c] * bmean[c]).max(0.0).sqrt().max(1e-3));
    let amean = [0usize, 1, 2].map(|c| asum[c] / weight_sum);
    let astd = [0usize, 1, 2].map(|c| (asq[c] / weight_sum - amean[c] * amean[c]).max(0.0).sqrt().max(1e-3));
    let mut out = base.clone();
    let s = strength as f64;
    for (bp, op) in base.pixels().zip(out.pixels_mut()) {
        for c in 0..3 {
            let b = bp.0[c] as f64;
            let target = (b - bmean[c]) / bstd[c] * astd[c] + amean[c];
            let mixed = b + (target - b) * s;
            op.0[c] = mixed.clamp(0.0, 255.0) as u8;
        }
    }
    out
}

/// 底纹叠加：图片铺满整张贴图后按强度混合。
fn compose_underlay(base: &RgbaImage, art: &RgbaImage, strength: f32) -> RgbaImage {
    let (w, h) = base.dimensions();
    let art = resize_art(art, w, h);
    let mut out = base.clone();
    for ((bp, ap), op) in base.pixels().zip(art.pixels()).zip(out.pixels_mut()) {
        let alpha = ap.0[3] as f32 / 255.0;
        let mix = strength * alpha;
        for c in 0..3 {
            let b = bp.0[c] as f32;
            let a = ap.0[c] as f32;
            op.0[c] = (b + (a - b) * mix).round().clamp(0.0, 255.0) as u8;
        }
    }
    out
}

/// 贴花：图片按位置/大小放到画布上，边缘羽化后叠加。
fn compose_decal(base: &RgbaImage, art: &RgbaImage, opts: ComposeOptions) -> RgbaImage {
    let (w, h) = base.dimensions();
    let side = ((w.min(h) as f32) * opts.scale.clamp(0.05, 1.0)).round().max(4.0) as u32;
    let decal = resize_art(art, side, side);
    let ox = ((opts.center_x.clamp(0.0, 1.0) * w as f32) - side as f32 / 2.0)
        .round()
        .clamp(0.0, w.saturating_sub(side) as f32) as u32;
    let oy = ((opts.center_y.clamp(0.0, 1.0) * h as f32) - side as f32 / 2.0)
        .round()
        .clamp(0.0, h.saturating_sub(side) as f32) as u32;
    let mut out = base.clone();
    let half = side as f32 / 2.0;
    for dy in 0..side {
        for dx in 0..side {
            let x = ox + dx;
            let y = oy + dy;
            if x >= w || y >= h {
                continue;
            }
            let cdx = (dx as f32 + 0.5 - half) / half;
            let cdy = (dy as f32 + 0.5 - half) / half;
            let dist = (cdx * cdx + cdy * cdy).sqrt();
            let feather = (1.0 - (dist - 0.55) / 0.35).clamp(0.0, 1.0);
            if feather <= 0.0 {
                continue;
            }
            let bp = base.get_pixel(x, y);
            let ap = decal.get_pixel(dx, dy);
            let mut px = *bp;
            let alpha = ap.0[3] as f32 / 255.0;
            let mix = opts.strength.clamp(0.0, 1.0) * feather * alpha;
            for c in 0..3 {
                let b = bp.0[c] as f32;
                let a = ap.0[c] as f32;
                px.0[c] = (b + (a - b) * mix).round().clamp(0.0, 255.0) as u8;
            }
            out.put_pixel(x, y, px);
        }
    }
    out
}

fn compose_texture(base: &RgbaImage, art: &RgbaImage, effect: ComposeEffect, opts: ComposeOptions) -> RgbaImage {
    let strength = opts.strength.clamp(0.0, 1.0);
    match effect {
        ComposeEffect::Color => compose_color(base, art, strength),
        ComposeEffect::Underlay => compose_underlay(base, art, strength),
        ComposeEffect::Decal => compose_decal(base, art, ComposeOptions { strength, ..opts }),
    }
}

/// 判断文件名是否属于某个槽位。
/// 去掉扩展名后，剩余部分必须以 `_{suffix}` 结尾，且去掉该后缀后的部分
/// 等于坦克名（`110_BC` 里的 `110`）或以 `_{坦克名}` 结尾（`Ch11_110_BC` 里的 `Ch11_110`）。
/// `suffix` 为空表示主贴图：文件名去掉扩展名后必须正好是坦克名。
fn matches_slot_filename(file: &str, name: &str, suffix: &str) -> bool {
    const EXTENSIONS: [&str; 4] = [".dx11.dds.dvpl", ".dx11.pvr.dvpl", ".dds.dvpl", ".pvr.dvpl"];
    let Some(stem) = EXTENSIONS.iter().find_map(|ext| file.strip_suffix(ext)) else {
        return false;
    };
    if suffix.is_empty() {
        return stem == name;
    }
    let Some(base) = stem.strip_suffix(&format!("_{suffix}")) else {
        return false;
    };
    base == name || base.ends_with(&format!("_{name}"))
}

/// 按真实文件名规则扫描坦克的所有贴图槽位。
/// 注意：`images/`、`images_pbr/`、`CamouflageMasks/` 都在国家目录下，不在坦克子目录里；
/// 且 PBR/迷彩文件可能带车型前缀（如 `Ch11_110_BC`、`Ch11_110_CM`），必须按后缀匹配而不是拼死路径。
fn discover_slots(data: &Path, tank: &str) -> Result<Vec<SlotDto>> {
    let tank = sanitize_tank(tank)?;
    let (parent, name) = tank.rsplit_once('/').context("无法解析坦克路径")?;
    let mut out: Vec<SlotDto> = Vec::new();

    let mut add = |slot: &str, kind: &str, rel: String| {
        let full = data.join(&rel);
        if !full.is_file() {
            return;
        }
        // 无法识别的贴图格式（如履带的非 8bpp PVR）不列为可替换槽位，避免误写。
        let Ok((w, h, mips, fmt)) = probe_texture(&full, kind) else {
            return;
        };
        out.push(SlotDto {
            slot: slot.to_string(),
            label: slot_label(slot),
            rel_path: rel,
            kind: kind.to_string(),
            width: w,
            height: h,
            mips,
            format: fmt,
            size: fs::metadata(&full).map(|m| m.len()).unwrap_or(0),
            modified: super::voice::differs_from_backup(&full),
        });
    };

    add(SLOT_DIFFUSE, "dds", format!("{parent}/images/{name}.dx11.dds.dvpl"));
    add(SLOT_NORMAL, "dds", format!("{parent}/images/{name}_NM.dx11.dds.dvpl"));

    let pbr_rel = format!("{parent}/images_pbr");
    let pbr_names: Vec<String> = fs::read_dir(data.join(&pbr_rel))
        .map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().to_string())
                .collect()
        })
        .unwrap_or_default();
    for (suffix, slot) in [
        ("BC", SLOT_PBR_BASE),
        ("NM", SLOT_PBR_NORMAL),
        ("RM", SLOT_PBR_RM),
        ("MASK", SLOT_PBR_MASK),
        ("MISC", SLOT_PBR_MISC),
    ] {
        if let Some(fn_) = pbr_names.iter().find(|f| matches_slot_filename(f, name, suffix)) {
            add(slot, "dds", format!("{pbr_rel}/{fn_}"));
        }
    }

    let cm_rel = format!("{parent}/CamouflageMasks");
    if let Ok(entries) = fs::read_dir(data.join(&cm_rel)) {
        for e in entries.flatten() {
            let fn_ = e.file_name().to_string_lossy().to_string();
            if matches_slot_filename(&fn_, name, "CM") {
                add(SLOT_CAMO, "pvr", format!("{cm_rel}/{fn_}"));
                break;
            }
        }
    }

    Ok(out)
}

// ---------------------------------------------------------------------------
// Tauri commands
// ---------------------------------------------------------------------------

/// 扫描游戏目录里的坦克（有漫反射贴图的才算可改）。
#[tauri::command(async)]
pub fn tank_list(root: String) -> Result<Vec<TankDto>, String> {
    let tanks_dir = data_dir(&root).join("3d").join("Tanks");
    if !tanks_dir.is_dir() {
        return Err(format!("找不到坦克目录：{}", tanks_dir.display()));
    }
    let nations = fs::read_dir(&tanks_dir).map_err(|e| format!("无法读取 {}：{e}", tanks_dir.display()))?;
    let mut out = Vec::new();
    for nation_entry in nations.flatten() {
        let nation_path = nation_entry.path();
        if !nation_path.is_dir() {
            continue;
        }
        let nation = nation_entry.file_name().to_string_lossy().to_string();
        let Ok(entries) = fs::read_dir(&nation_path) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let file_name = entry.file_name().to_string_lossy().to_string();
            let Some(stem) = file_name.strip_suffix(".sc2.dvpl") else { continue };
            let diffuse = nation_path.join("images").join(format!("{stem}.dx11.dds.dvpl"));
            if !diffuse.is_file() {
                continue;
            }
            out.push(TankDto {
                path: format!("3d/Tanks/{nation}/{stem}"),
                name: stem.to_string(),
                nation: nation.clone(),
            });
        }
    }
    out.sort_by(|a, b| a.nation.cmp(&b.nation).then(a.name.cmp(&b.name)));
    Ok(out)
}

/// 列出某辆坦克的可替换贴图槽位（按真实文件扫描）。
#[tauri::command(async)]
pub fn tank_slots(root: String, tank: String) -> Result<Vec<SlotDto>, String> {
    let data = data_dir(&root);
    discover_slots(&data, &tank).map_err(|e| format!("{e:#}"))
}

/// 生成槽位缩略图（base64 PNG），用于界面预览。
#[tauri::command(async)]
pub fn texture_preview(root: String, rel_path: String) -> Result<String, String> {
    let rel = sanitize_rel(&rel_path).map_err(|e| format!("{e:#}"))?;
    let full = data_dir(&root).join(&rel);
    let bytes = read_dvpl(&full).map_err(|e| format!("{e:#}"))?;
    let img = if rel.ends_with(".pvr.dvpl") {
        parse_pvr(&bytes).map(|info| decode_pvr(&info)).map_err(|e| format!("{e:#}"))?
    } else {
        decode_dds(&bytes).map_err(|e| format!("{e:#}"))?
    };
    let thumb = thumbnail(&img, PREVIEW_MAX);
    let mut buffer = Cursor::new(Vec::new());
    thumb
        .write_to(&mut buffer, image::ImageFormat::Png)
        .map_err(|e| format!("无法编码预览图：{e}"))?;
    Ok(B64.encode(buffer.into_inner()))
}

fn unique_slot_defs<'a>(discovered: &'a [SlotDto], slots: &[String]) -> Result<Vec<&'a SlotDto>, String> {
    if slots.is_empty() {
        return Err("请至少选择一个要替换的槽位。".into());
    }
    let mut missing = Vec::new();
    for slot in slots {
        if !missing.contains(slot) && !discovered.iter().any(|item| &item.slot == slot) {
            missing.push(slot.clone());
        }
    }
    if !missing.is_empty() {
        return Err(format!("这些槽位在这辆坦克上不存在：{}。请刷新槽位列表后再试。", missing.join("、")));
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut defs = Vec::new();
    for slot in slots {
        if seen.insert(slot.as_str()) {
            if let Some(def) = discovered.iter().find(|item| &item.slot == slot) {
                defs.push(def);
            }
        }
    }
    Ok(defs)
}

fn resize_for_slot(img: &RgbaImage, def: &SlotDto, size: Option<u32>) -> Result<RgbaImage> {
    validate_output_size(size)?;
    let (width, height) = match size {
        Some(value) => (value, value),
        None => {
            validate_dimensions(def.width, def.height)?;
            (def.width, def.height)
        }
    };
    if img.width() == width && img.height() == height {
        Ok(img.clone())
    } else {
        Ok(image::imageops::resize(img, width, height, FilterType::Lanczos3))
    }
}

fn encode_texture_payload(def: &SlotDto, full: &Path, img: &RgbaImage) -> Result<Vec<u8>> {
    validate_dimensions(img.width(), img.height())?;
    let bytes = read_dvpl(full)?;
    let encoded = if def.kind == "pvr" {
        let info = parse_pvr(&bytes)?;
        build_pvr(&info, img)?
    } else {
        let info = parse_dds(&bytes)?;
        build_dds(img, info.format)?
    };
    dvpl::pack(&encoded).context("无法封装 DVPL")
}

fn commit_texture_plan(plan: Vec<(PathBuf, Vec<u8>)>) -> Result<Vec<String>, String> {
    let backups = resourcefs::write_files_atomic(&plan)
        .map_err(|e| format!("写入贴图失败，已回滚已写入的槽位：{e:#}"))?;
    Ok(backups.into_iter().map(|path| {
        path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
    }).collect())
}

/// 用一张图片替换指定槽位：全部槽位先编码完成，再一次性提交（失败回滚）。
#[tauri::command(async)]
pub fn texture_apply(
    root: String,
    tank: String,
    slots: Vec<String>,
    png_path: String,
    size: Option<u32>,
) -> Result<ApplyResult, String> {
    crate::commands::runtime::ensure_game_stopped()?;
    validate_output_size(size).map_err(|e| format!("{e:#}"))?;
    let tank = sanitize_tank(&tank).map_err(|e| format!("{e:#}"))?;
    let data = data_dir(&root);
    let discovered = discover_slots(&data, &tank).map_err(|e| format!("{e:#}"))?;
    let defs = unique_slot_defs(&discovered, &slots)?;
    let source = load_art(&png_path).map_err(|e| format!("{e:#}"))?;

    let mut plan = Vec::with_capacity(defs.len());
    let mut applied = Vec::with_capacity(defs.len());
    for def in defs {
        let full = data.join(&def.rel_path);
        let resized = resize_for_slot(&source, def, size).map_err(|e| format!("槽位 {}：{e:#}", def.slot))?;
        let packed = encode_texture_payload(def, &full, &resized).map_err(|e| format!("槽位 {}：{e:#}", def.slot))?;
        applied.push(AppliedSlot {
            slot: def.slot.clone(),
            rel_path: def.rel_path.clone(),
            bytes: packed.len() as u64,
            width: resized.width(),
            height: resized.height(),
        });
        plan.push((full, packed));
    }
    let backups = commit_texture_plan(plan)?;
    Ok(ApplyResult { applied, backups })
}

/// 清理旧备份：每个文件保留最早的原版备份和最近 `keep - 1` 份备份。
#[tauri::command(async)]
pub fn texture_backups_prune(root: String, keep: u32) -> Result<usize, String> {
    let base = data_dir(&root).join("3d").join("Tanks");
    let mut out = Vec::new();
    collect_backups(&base, &base, &mut out);
    let keep = keep.max(1) as usize;
    let mut groups: std::collections::BTreeMap<String, Vec<&BackupDto>> = Default::default();
    for item in &out {
        groups.entry(item.rel_path.clone()).or_default().push(item);
    }
    let mut removed = 0usize;
    for (_rel, mut items) in groups {
        items.sort_by(|a, b| (a.stamp, a.seq, &a.backup_rel).cmp(&(b.stamp, b.seq, &b.backup_rel)));
        if items.len() <= keep {
            continue;
        }
        let remove_end = items.len() - (keep - 1);
        for item in items.iter().take(remove_end).skip(1) {
            let path = base.join(&item.backup_rel);
            match fs::remove_file(&path) {
                Ok(()) => removed += 1,
                Err(error) => return Err(format!("无法删除 {}：{error}", path.display())),
            }
        }
    }
    Ok(removed)
}

#[tauri::command(async)]
pub fn texture_backups(root: String) -> Result<Vec<BackupDto>, String> {
    let base = data_dir(&root).join("3d").join("Tanks");
    let mut out = Vec::new();
    collect_backups(&base, &base, &mut out);
    out.sort_by(|a, b| (b.stamp, b.seq, &b.backup_rel).cmp(&(a.stamp, a.seq, &a.backup_rel)));
    Ok(out)
}

/// 从指定备份恢复；未指定时取最新备份。恢复前会备份当前文件。
#[tauri::command(async)]
pub fn texture_restore(root: String, rel_path: String, backup_rel: Option<String>) -> Result<String, String> {
    crate::commands::runtime::ensure_game_stopped()?;
    let rel = sanitize_rel(&rel_path).map_err(|e| format!("{e:#}"))?;
    let data = data_dir(&root);
    let full = data.join(rel);
    let (Some(parent), Some(_name)) = (full.parent(), full.file_name()) else {
        return Err("无效的恢复路径。".into());
    };
    let entries = super::voice::backup_entries(&full);
    let selected = match backup_rel {
        Some(requested) => {
            let wanted = data.join(sanitize_rel(&requested).map_err(|e| format!("{e:#}"))?);
            if wanted.parent() != Some(parent) {
                return Err("指定的备份不属于该贴图。".into());
            }
            entries.iter()
                .find(|(_, _, path)| path == &wanted)
                .map(|(_, _, path)| path.clone())
                .ok_or_else(|| format!("没有找到指定备份：{requested}"))?
        }
        None => entries.last().map(|(_, _, path)| path.clone())
            .ok_or_else(|| "没有找到该文件的备份。".to_string())?,
    };
    let same = match (fs::read(&full), fs::read(&selected)) {
        (Ok(current), Ok(backup)) => current == backup,
        _ => false,
    };
    if !same {
        if full.is_file() { super::voice::backup_file(&full).map_err(|e| format!("{e:#}"))?; }
        resourcefs::copy_atomic(&selected, &full).map_err(|e| format!("无法恢复：{e}"))?;
    }
    Ok(selected.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default())
}

// ---------------------------------------------------------------------------
// 智能合成相关命令
// ---------------------------------------------------------------------------

/// 底图缓存：合成预览拖动滑块时避免反复解码同一文件。
/// 以（路径, mtime, 字节数）为键，文件变化自动失效；最多保留 4 条。
/// 预览底图缓存：512² 缩略尺度。compose 预览的输出本来就是 512²，
/// 直接在缩略尺度合成可把逐像素计算降到 1/16，拖动滑块不再卡顿。
fn cached_preview_base(full: &Path, rel: &str) -> Result<std::sync::Arc<RgbaImage>> {
    type CacheEntry = (PathBuf, std::time::SystemTime, u64, std::sync::Arc<RgbaImage>);
    static CACHE: std::sync::OnceLock<std::sync::Mutex<Vec<CacheEntry>>> = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(Vec::new()));
    let meta = fs::metadata(full).with_context(|| format!("无法读取 {}", full.display()))?;
    let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
    let size = meta.len();
    let lock = || cache.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(hit) = lock().iter().find(|(p, m, l, _)| *p == *full && *m == mtime && *l == size) {
        return Ok(hit.3.clone());
    }
    let base = cached_load_base(full, rel)?;
    let img = std::sync::Arc::new(image::imageops::resize(base.as_ref(), 512, 512, FilterType::Triangle));
    let mut guard = lock();
    guard.retain(|(p, _, _, _)| p != full);
    guard.push((full.to_path_buf(), mtime, size, img.clone()));
    if guard.len() > 4 {
        guard.remove(0);
    }
    Ok(img)
}

fn cached_load_base(full: &Path, rel: &str) -> Result<std::sync::Arc<RgbaImage>> {
    type CacheEntry = (PathBuf, std::time::SystemTime, u64, std::sync::Arc<RgbaImage>);
    static CACHE: std::sync::OnceLock<std::sync::Mutex<Vec<CacheEntry>>> = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(Vec::new()));
    let meta = fs::metadata(full).with_context(|| format!("无法读取 {}", full.display()))?;
    let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
    let size = meta.len();
    let lock = || cache.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(hit) = lock().iter().find(|(p, m, l, _)| *p == *full && *m == mtime && *l == size) {
        return Ok(hit.3.clone());
    }
    let img = std::sync::Arc::new(load_slot_base(full, rel)?);
    let mut guard = lock();
    guard.retain(|(p, _, _, _)| p != full);
    guard.push((full.to_path_buf(), mtime, size, img.clone()));
    if guard.len() > 4 {
        guard.remove(0);
    }
    Ok(img)
}

/// 读取槽位原始贴图（DDS 或 PVR 的 mip0），返回 RGBA 图。
fn load_slot_base(full: &Path, rel: &str) -> Result<RgbaImage> {
    let bytes = read_dvpl(full)?;
    if rel.ends_with(".pvr.dvpl") {
        let info = parse_pvr(&bytes)?;
        Ok(decode_pvr(&info))
    } else {
        decode_dds(&bytes)
    }
}

/// 合成预览：返回合成结果的缩略 PNG（base64），供界面实时显示。
#[tauri::command(async)]
pub fn texture_compose_preview(
    root: String,
    rel_path: String,
    png_path: String,
    effect: String,
    strength: f64,
    center_x: f64,
    center_y: f64,
    scale: f64,
) -> Result<String, String> {
    let effect = parse_effect(&effect).map_err(|e| format!("{e:#}"))?;
    let rel = sanitize_rel(&rel_path).map_err(|e| format!("{e:#}"))?;
    let full = data_dir(&root).join(&rel);
    // 预览直接在 512² 缩略尺度合成：输出尺寸与旧版一致，计算量降到 1/16。
    let base = cached_preview_base(&full, &rel).map_err(|e| format!("{e:#}"))?;
    let art = cached_load_art(&png_path).map_err(|e| format!("{e:#}"))?;
    let opts = ComposeOptions {
        strength: strength as f32,
        center_x: center_x as f32,
        center_y: center_y as f32,
        scale: scale as f32,
    };
    let thumb = compose_texture(&base, &art, effect, opts);
    let mut buffer = std::io::Cursor::new(Vec::new());
    thumb
        .write_to(&mut buffer, image::ImageFormat::Png)
        .map_err(|e| format!("无法编码预览图：{e}"))?;
    Ok(B64.encode(buffer.into_inner()))
}

/// 合成并应用：把导入图片按效果融合进贴图后写回（原文件自动备份）。
#[tauri::command(async)]
pub fn texture_apply_composed(
    root: String,
    tank: String,
    slots: Vec<String>,
    png_path: String,
    size: Option<u32>,
    effect: String,
    strength: f64,
    center_x: f64,
    center_y: f64,
    scale: f64,
) -> Result<ApplyResult, String> {
    crate::commands::runtime::ensure_game_stopped()?;
    validate_output_size(size).map_err(|e| format!("{e:#}"))?;
    let effect = parse_effect(&effect).map_err(|e| format!("{e:#}"))?;
    let opts = ComposeOptions {
        strength: strength as f32,
        center_x: center_x as f32,
        center_y: center_y as f32,
        scale: scale as f32,
    };
    let tank = sanitize_tank(&tank).map_err(|e| format!("{e:#}"))?;
    let data = data_dir(&root);
    let art = cached_load_art(&png_path).map_err(|e| format!("{e:#}"))?;
    let discovered = discover_slots(&data, &tank).map_err(|e| format!("{e:#}"))?;
    let defs = unique_slot_defs(&discovered, &slots)?;

    let mut applied = Vec::with_capacity(defs.len());
    let mut plan = Vec::with_capacity(defs.len());
    for def in defs {
        let full = data.join(&def.rel_path);
        let base = load_slot_base(&full, &def.rel_path).map_err(|e| format!("{e:#}"))?;
        let composed = compose_texture(&base, &art, effect, opts);
        let resized = resize_for_slot(&composed, def, size).map_err(|e| format!("槽位 {}：{e:#}", def.slot))?;
        let packed = encode_texture_payload(def, &full, &resized).map_err(|e| format!("槽位 {}：{e:#}", def.slot))?;
        applied.push(AppliedSlot {
            slot: def.slot.clone(),
            rel_path: def.rel_path.clone(),
            bytes: packed.len() as u64,
            width: resized.width(),
            height: resized.height(),
        });
        plan.push((full, packed));
    }
    let backups = commit_texture_plan(plan)?;
    Ok(ApplyResult { applied, backups })
}

/// 导出整张贴图为 PNG 模板，供用户在外部工具里编辑。
#[tauri::command(async)]
pub fn texture_export_template(root: String, rel_path: String, out_path: String) -> Result<u64, String> {
    let rel = sanitize_rel(&rel_path).map_err(|e| format!("{e:#}"))?;
    let full = data_dir(&root).join(&rel);
    let img = load_slot_base(&full, &rel).map_err(|e| format!("{e:#}"))?;
    img.save(&out_path).map_err(|e| format!("无法写入 {out_path}：{e}"))?;
    Ok(fs::metadata(&out_path).map(|m| m.len()).unwrap_or(0))
}

/// 导出合成后的整张贴图为 PNG（原尺寸），方便预览或分享。
#[tauri::command(async)]
pub fn texture_export_composed(
    root: String,
    rel_path: String,
    png_path: String,
    effect: String,
    strength: f64,
    center_x: f64,
    center_y: f64,
    scale: f64,
    out_path: String,
) -> Result<u64, String> {
    let effect = parse_effect(&effect).map_err(|e| format!("{e:#}"))?;
    let rel = sanitize_rel(&rel_path).map_err(|e| format!("{e:#}"))?;
    let full = data_dir(&root).join(&rel);
    let base = cached_load_base(&full, &rel).map_err(|e| format!("{e:#}"))?;
    let art = cached_load_art(&png_path).map_err(|e| format!("{e:#}"))?;
    let opts = ComposeOptions {
        strength: strength as f32,
        center_x: center_x as f32,
        center_y: center_y as f32,
        scale: scale as f32,
    };
    let composed = compose_texture(&base, &art, effect, opts);
    composed.save(&out_path).map_err(|e| format!("无法写入 {out_path}：{e}"))?;
    Ok(fs::metadata(&out_path).map(|m| m.len()).unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_image(w: u32, h: u32) -> RgbaImage {
        let mut img = RgbaImage::new(w, h);
        for (x, y, pixel) in img.enumerate_pixels_mut() {
            *pixel = image::Rgba([(x * 7 % 256) as u8, (y * 11 % 256) as u8, ((x + y) * 5 % 256) as u8, 255]);
        }
        img
    }

    fn dds_expected_len(format: DdsFormat, width: u32, height: u32) -> usize {
        let mut expected = format.header_len();
        let (mut w, mut h) = (width, height);
        loop {
            expected += format.tx().compressed_size(w as usize, h as usize);
            if w <= 1 && h <= 1 {
                break;
            }
            w = (w / 2).max(1);
            h = (h / 2).max(1);
        }
        expected
    }

    #[test]
    fn cached_base_hits_until_file_changes() {
        let dir = std::env::temp_dir().join(format!("dava-cache-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.dx11.dds.dvpl");
        let packed = dvpl::pack(&build_dds(&sample_image(8, 8), DdsFormat::Bc3).unwrap()).unwrap();
        fs::write(&file, &packed).unwrap();

        let first = cached_load_base(&file, "USA/images/a.dx11.dds.dvpl").unwrap();
        let second = cached_load_base(&file, "USA/images/a.dx11.dds.dvpl").unwrap();
        assert!(std::sync::Arc::ptr_eq(&first, &second), "同一文件应命中缓存");

        std::thread::sleep(std::time::Duration::from_millis(20));
        let bigger = dvpl::pack(&build_dds(&sample_image(16, 16), DdsFormat::Bc3).unwrap()).unwrap();
        fs::write(&file, &bigger).unwrap();
        let third = cached_load_base(&file, "USA/images/a.dx11.dds.dvpl").unwrap();
        assert!(!std::sync::Arc::ptr_eq(&first, &third), "文件变化后应重新解码");
        assert_eq!(third.width(), 16);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preview_base_cache_hits_and_scales() {
        let dir = std::env::temp_dir().join(format!("dava-preview-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.dx11.dds.dvpl");
        let packed = dvpl::pack(&build_dds(&sample_image(64, 64), DdsFormat::Bc3).unwrap()).unwrap();
        fs::write(&file, &packed).unwrap();

        let first = cached_preview_base(&file, "USA/images/a.dx11.dds.dvpl").unwrap();
        let second = cached_preview_base(&file, "USA/images/a.dx11.dds.dvpl").unwrap();
        assert!(std::sync::Arc::ptr_eq(&first, &second), "同一文件应命中缩略缓存");
        assert_eq!((first.width(), first.height()), (512, 512), "预览底图应为 512²");
        let _ = std::fs::remove_dir_all(&dir);
    }


    #[test]
    fn dds_header_roundtrip_bc3() {
        let img = sample_image(64, 64);
        let dds = build_dds(&img, DdsFormat::Bc3).unwrap();
        let info = parse_dds(&dds).unwrap();
        assert_eq!((info.width, info.height), (64, 64));
        assert_eq!(info.format, DdsFormat::Bc3);
        assert_eq!(info.mips, 7);
        assert_eq!(info.header_len, 128);
        assert_eq!(dds.len(), dds_expected_len(DdsFormat::Bc3, 64, 64));
    }

    #[test]
    fn dds_header_roundtrip_bc1_srgb() {
        let img = sample_image(32, 32);
        let dds = build_dds(&img, DdsFormat::Bc1Srgb).unwrap();
        let info = parse_dds(&dds).unwrap();
        assert_eq!((info.width, info.height), (32, 32));
        assert_eq!(info.format, DdsFormat::Bc1Srgb);
        assert_eq!(info.header_len, 148);
        assert_eq!(&dds[84..88], b"DX10");
        assert_eq!(u32::from_le_bytes(dds[128..132].try_into().unwrap()), DXGI_BC1_UNORM_SRGB);
    }

    #[test]
    fn dds_header_roundtrip_dxt1_and_dxt3() {
        let img = sample_image(32, 32);
        let bc1 = build_dds(&img, DdsFormat::Bc1).unwrap();
        assert_eq!(&bc1[84..88], b"DXT1");
        assert_eq!(parse_dds(&bc1).unwrap().format, DdsFormat::Bc1);
        let bc2 = build_dds(&img, DdsFormat::Bc2).unwrap();
        assert_eq!(&bc2[84..88], b"DXT3");
        assert_eq!(parse_dds(&bc2).unwrap().format, DdsFormat::Bc2);
    }

    #[test]
    fn pvr_roundtrip() {
        // 构造一个 4x4 的 8bpp PVR3，替换为 8x8 后应更新尺寸与 mip 数。
        let mut header = vec![0u8; 52];
        header[0..4].copy_from_slice(PVR_MAGIC);
        header[8..12].copy_from_slice(&PVR3_FORMAT_UNCOMPRESSED.to_le_bytes());
        header[24..28].copy_from_slice(&4u32.to_le_bytes());
        header[28..32].copy_from_slice(&4u32.to_le_bytes());
        header[44..48].copy_from_slice(&3u32.to_le_bytes()); // 4→2→1
        header[48..52].copy_from_slice(&0u32.to_le_bytes());
        let mut pixels = Vec::new();
        // 4x4 的 mip 链：16 + 4 + 1 像素
        for v in 1..=21u8 {
            pixels.push(v);
        }
        let mut data = header.clone();
        data.extend_from_slice(&pixels);
        let info = parse_pvr(&data).unwrap();
        assert_eq!((info.width, info.height), (4, 4));
        assert_eq!(info.mips, 3);

        let img = sample_image(8, 8);
        let built = build_pvr(&info, &img).unwrap();
        assert_eq!(built.len(), 52 + 8 * 8 + 4 * 4 + 2 * 2 + 1);
        let rebuilt = parse_pvr(&built).unwrap();
        assert_eq!((rebuilt.width, rebuilt.height), (8, 8));
        assert_eq!(rebuilt.mips, 4); // 8→4→2→1
    }

    #[test]
    fn decode_thumbnail_roundtrip() {
        let img = sample_image(64, 64);
        let dds = build_dds(&img, DdsFormat::Bc3).unwrap();
        let decoded = decode_dds(&dds).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (64, 64));
        let thumb = thumbnail(&decoded, 32);
        assert_eq!((thumb.width(), thumb.height()), (32, 32));
    }

    #[test]
    fn mip_count_matches_official_layout() {
        assert_eq!(mip_count(2048, 2048), 12);
        assert_eq!(mip_count(1024, 1024), 11);
        assert_eq!(mip_count(1, 1), 1);
    }

    #[test]
    fn relative_backup_paths_are_accepted() {
        assert_eq!(sanitize_rel("China/images/110.dx11.dds.dvpl").unwrap(), "3d/Tanks/China/images/110.dx11.dds.dvpl");
        assert_eq!(sanitize_rel("3d/Tanks/usa/x.dvpl").unwrap(), "3d/Tanks/usa/x.dvpl");
        assert!(sanitize_rel("../evil").is_err());
    }

    #[test]
    fn compose_effects_keep_dimensions_and_alpha() {
        let mut base = sample_image(16, 16);
        // 给底色一点差异，让统计量不退化。
        for (x, y, px) in base.enumerate_pixels_mut() {
            px.0 = [(x * 8) as u8, (y * 8) as u8, ((x + y) * 4) as u8, 255];
        }
        let art = sample_image(8, 8);
        let opts = |strength: f32| ComposeOptions {
            strength,
            center_x: 0.5,
            center_y: 0.5,
            scale: 0.5,
        };
        for (effect, s) in [
            (ComposeEffect::Color, 0.6),
            (ComposeEffect::Underlay, 0.6),
            (ComposeEffect::Decal, 0.6),
        ] {
            let out = compose_texture(&base, &art, effect, opts(s));
            assert_eq!(out.dimensions(), base.dimensions());
            assert!(out.pixels().all(|p| p.0[3] == 255), "alpha 必须保持不变");
        }
        // 强度 0 时三种效果都应接近原图。
        for effect in [ComposeEffect::Color, ComposeEffect::Underlay, ComposeEffect::Decal] {
            assert_eq!(compose_texture(&base, &art, effect, opts(0.0)), base);
        }
    }

    #[test]
    fn truncated_dx10_header_is_rejected_instead_of_panicking() {
        let mut data = vec![0u8; 140];
        data[0..4].copy_from_slice(DDS_MAGIC);
        data[4..8].copy_from_slice(&124u32.to_le_bytes());
        data[84..88].copy_from_slice(b"DX10");
        let error = parse_dds(&data).unwrap_err().to_string();
        assert!(error.contains("DX10"), "unexpected error: {error}");
    }

    #[test]
    fn transparent_reference_pixels_do_not_change_composition() {
        let mut base = RgbaImage::from_pixel(8, 8, image::Rgba([40, 80, 120, 255]));
        base.put_pixel(0, 0, image::Rgba([200, 100, 50, 255]));
        let art = RgbaImage::from_pixel(8, 8, image::Rgba([255, 0, 0, 0]));
        let opts = ComposeOptions { strength: 1.0, center_x: 0.5, center_y: 0.5, scale: 0.5 };
        for effect in [ComposeEffect::Color, ComposeEffect::Underlay, ComposeEffect::Decal] {
            assert_eq!(compose_texture(&base, &art, effect, opts), base, "effect {effect:?} must ignore hidden RGB");
        }
    }
}
