import { Component, type ErrorInfo, type ReactNode } from "react";

interface Props { children: ReactNode; label?: string; }
interface State { error: Error | null; }

/// 防止单个视图组件抛错导致整个窗口黑屏（material 黑屏事故的防护层）。
/// 使用方式：给每个视图独立包一层，并传 key 以便切换视图时自动重置。
export class ErrorBoundary extends Component<Props, State> {
  state: State = { error: null };

  static getDerivedStateFromError(error: Error): State {
    return { error };
  }

  componentDidCatch(error: Error, info: ErrorInfo) {
    console.error(`[ErrorBoundary ${this.props.label ?? "app"}]`, error, info);
  }

  render() {
    if (this.state.error) {
      return (
        <div className="error-boundary">
          <div className="error-boundary-card">
            <h2>页面渲染出错了</h2>
            <p className="muted">{this.props.label ? `「${this.props.label}」模块出现异常，切换到其他页面不受影响。` : "界面出现异常。"}</p>
            <pre className="error-boundary-detail">{String(this.state.error?.message ?? this.state.error)}</pre>
            <div className="dialog-actions">
              <button className="primary" onClick={() => this.setState({ error: null })}>重试</button>
            </div>
          </div>
        </div>
      );
    }
    return this.props.children;
  }
}
