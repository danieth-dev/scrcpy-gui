export type ToastKind = 'info' | 'success' | 'warn' | 'error';

export interface ToastItem {
  id: number;
  message: string;
  type: ToastKind;
  actionLabel?: string;
  onAction?: () => void;
}

class ToastStore {
  items = $state<ToastItem[]>([]);
  private nextId = 1;

  show(
    message: string,
    type: ToastKind = 'info',
    opts?: { actionLabel?: string; onAction?: () => void; duration?: number }
  ): void {
    const id = this.nextId++;
    const item: ToastItem = {
      id,
      message,
      type,
      actionLabel: opts?.actionLabel,
      onAction: opts?.onAction,
    };
    this.items = [...this.items, item];
    const ms = opts?.duration ?? (opts?.actionLabel ? 6500 : 3500);
    setTimeout(() => {
      this.dismiss(id);
    }, ms);
  }

  dismiss(id: number): void {
    this.items = this.items.filter((t) => t.id !== id);
  }
}

export const toasts = new ToastStore();
