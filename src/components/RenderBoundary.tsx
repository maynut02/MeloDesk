import { Component, type ReactNode } from "react";
import button from "./Button.module.css";
import { Backdrop } from "./player/Backdrop";
import { RefreshIcon } from "./icons";
import styles from "./RenderBoundary.module.css";

type Props = {
  children: ReactNode;
  scope?: "page" | "window" | "compact" | "player";
  onClose?: () => void;
};

export class RenderBoundary extends Component<Props, { failed: boolean; retries: number }> {
  state = { failed: false, retries: 0 };

  static getDerivedStateFromError() {
    return { failed: true };
  }

  componentDidUpdate(_: Props, previous: typeof this.state) {
    // Successful recovery should not turn the next unrelated failure into a full reload.
    if (previous.failed && !this.state.failed && this.state.retries) this.setState({ retries: 0 });
  }

  render() {
    if (!this.state.failed) return this.props.children;
    const { scope = "window", onClose } = this.props;
    const compact = scope === "compact";
    const reload = this.state.retries > 0;
    return (
      <>
        {scope === "page" ? <Backdrop /> : null}
        <div role="alert" className={`${styles.recovery} ${styles[scope]}`} data-render-recovery={scope}>
          {!compact && <p>화면을 표시할 수 없습니다.</p>}
          <div className={styles.actions}>
            <button
              type="button"
              className={`${button.pill} ${button.quiet}`}
              onClick={() => {
                if (reload) window.location.reload();
                else this.setState({ failed: false, retries: 1 });
              }}
            >
              <RefreshIcon />
              {reload ? "새로고침" : "다시 시도"}
            </button>
            {onClose && <button type="button" className={button.pill} onClick={() => {
              onClose();
              this.setState({ failed: false, retries: 0 });
            }}>닫기</button>}
          </div>
        </div>
      </>
    );
  }
}
