mod commands;

use resourcefs::DiskVfs;
use std::{path::PathBuf, sync::Mutex};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use tauri::Manager;

/// Shared application state - held across all Tauri commands.
pub struct AppState {
    /// The currently open VFS. `None` until the user opens a game directory.
    pub vfs: Mutex<Option<DiskVfs>>,
    pub game_root: Mutex<Option<PathBuf>>,
    pub runtime_root: Mutex<Option<PathBuf>>,
    /// Cooperative cancellation flag for the currently running DVPL unpack job.
    pub unpack_cancel: Arc<AtomicBool>,
    pub presence: commands::presence::PresenceService,
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .manage(AppState {
            vfs: Mutex::new(None),
            game_root: Mutex::new(None),
            runtime_root: Mutex::new(None),
            unpack_cancel: Arc::new(AtomicBool::new(false)),
            presence: commands::presence::PresenceService::new(),
        })
        .on_window_event(|window, event| {
            if matches!(event, tauri::WindowEvent::Destroyed) {
                window.state::<AppState>().presence.shutdown();
            }
        })
        .invoke_handler(tauri::generate_handler![
            // dvpl
            commands::dvpl::dvpl_pack,
            commands::dvpl::dvpl_unpack,
            // vfs
            commands::vfs::vfs_open,
            commands::vfs::vfs_list,
            commands::vfs::vfs_read,
            commands::vfs::vfs_write,
            commands::vfs::vfs_flush,
            commands::vfs::vfs_discard,
            commands::vfs::vfs_is_dirty,
            commands::vfs::vfs_dirty_paths,
            commands::vfs::vfs_discard_path,
            commands::vfs::vfs_backups,
            commands::vfs::vfs_restore_backup,
            commands::vfs::vfs_prune_backups,
            // resource intelligence
            commands::resource::resource_validate,
            commands::resource::resource_format,
            commands::resource::material_inspect,
            commands::resource::shader_index,
            commands::resource::shader_references,
            commands::resource::shader_symbol_map,
            // runtime, graphics and shader cache
            commands::runtime::runtime_get_path,
            commands::runtime::runtime_set_path,
            commands::runtime::graphics_load,
            commands::runtime::graphics_save,
            commands::runtime::graphics_backups,
            commands::runtime::graphics_restore,
            commands::runtime::game_process_status,
            commands::runtime::game_launch,
            commands::runtime::shader_cache_scan,
            commands::runtime::shader_cache_preview,
            commands::runtime::shader_cache_export,
            commands::runtime::shader_cache_compare,
            commands::runtime::shader_cache_clear,
            commands::runtime::shader_cache_backups,
            commands::runtime::shader_cache_restore,
            commands::runtime::shader_cache_delete_backup,
            // privacy-conscious Discord Rich Presence
            commands::presence::presence_set_enabled,
            commands::presence::presence_set_activity,
            commands::presence::presence_status,
            // game
            commands::game::game_detect,
            commands::game::game_probe,
            // texture workshop
            commands::textures::tank_list,
            commands::textures::tank_slots,
            commands::textures::texture_preview,
            commands::textures::texture_apply,
            commands::textures::texture_backups, commands::textures::texture_backups_prune,
            commands::textures::texture_restore,
            commands::textures::texture_compose_preview,
            commands::textures::texture_apply_composed,
            commands::textures::texture_export_template,
            commands::textures::texture_export_composed,
            // crew voice packs
            commands::voice::voice_list,
            commands::voice::voice_switch,
            commands::voice::voice_import,
            commands::voice::voice_backups, commands::voice::voice_backups_prune,
            commands::voice::voice_restore,
            commands::voice::voice_restore_backup,
            // crew voice pack crafting
            commands::voice_craft::voice_craft_slots,
            commands::voice_craft::voice_craft_build,
            commands::voice_craft::voice_craft_install,
            commands::voice_craft::voice_craft_export_media,
            // one-way dvpl unpacking
            commands::unpack::dvpl_scan,
            commands::unpack::dvpl_unpack_files,
            commands::unpack::dvpl_unpack_cancel,
            // external TTS bridge + wav processing
            commands::tts::tts_generate,
            commands::tts::wav_info,
            commands::tts::wav_preview,
            commands::tts::wav_trim,
            commands::tts::wav_normalize,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
