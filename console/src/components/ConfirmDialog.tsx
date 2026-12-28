import { useEffect, useRef } from 'react';
import type { ReactNode } from 'react';

import { Text } from './Text';

interface ConfirmDialogProps {
  open: boolean;
  title: string;
  message: string;
  /** What else there is to know before confirming, below the message. */
  children?: ReactNode;
  confirmLabel: string;
  cancelLabel: string;
  onConfirm: () => void;
  onCancel: () => void;
}

/** A modal confirmation: focus moves in on open (to the safe choice) and returns to whatever
 * had it when the dialog closes; Escape cancels. */
export function ConfirmDialog(props: ConfirmDialogProps) {
  const { open, title, message, children, confirmLabel, cancelLabel, onConfirm, onCancel } = props;
  const cancelRef = useRef<HTMLButtonElement>(null);
  const trigger = useRef<Element | null>(null);

  useEffect(() => {
    if (!open) return undefined;
    trigger.current = document.activeElement;
    cancelRef.current?.focus();
    return () => {
      if (trigger.current instanceof HTMLElement) trigger.current.focus();
    };
  }, [open]);

  // Heard before anything below the dialog hears it, wherever the focus is: Escape closes the
  // dialog and nothing else.
  useEffect(() => {
    if (!open) return undefined;
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      event.stopPropagation();
      onCancel();
    };
    document.addEventListener('keydown', onKey, true);
    return () => document.removeEventListener('keydown', onKey, true);
  }, [open, onCancel]);

  if (!open) return null;
  return (
    <div className="dialog-backdrop">
      <div role="dialog" aria-modal="true" aria-label={title}>
        <h2>
          <Text>{title}</Text>
        </h2>
        <p>
          <Text>{message}</Text>
        </p>
        {children}
        <div className="dialog-actions">
          <button type="button" ref={cancelRef} onClick={onCancel}>
            <Text>{cancelLabel}</Text>
          </button>
          <button type="button" className="danger" onClick={onConfirm}>
            <Text>{confirmLabel}</Text>
          </button>
        </div>
      </div>
    </div>
  );
}
