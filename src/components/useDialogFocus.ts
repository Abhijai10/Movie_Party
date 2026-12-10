import { useEffect, type RefObject } from "react";

const FOCUSABLE = [
  "a[href]",
  "button:not([disabled])",
  "input:not([disabled])",
  "select:not([disabled])",
  "textarea:not([disabled])",
  '[tabindex]:not([tabindex="-1"])',
].join(", ");

/**
 * M9A shared dialog focus behaviour: move focus in on mount, keep Tab (both
 * directions) inside the dialog while it is open, close on Escape when the
 * dialog is cancellable, and give focus back to the element that opened it.
 *
 * WCAG 2.2 — 2.4.3 Focus Order, 2.1.2 No Keyboard Trap (Escape is the way
 * out), 2.4.7 Focus Visible (focus returns somewhere sensible on close).
 */
export function useDialogFocus(
  ref: RefObject<HTMLElement | null>,
  options: { onEscape?: () => void } = {},
) {
  const { onEscape } = options;
  useEffect(() => {
    const node = ref.current;
    if (!node) {
      return;
    }
    const previouslyFocused =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;

    const first = node.querySelector<HTMLElement>(FOCUSABLE);
    (first ?? node).focus();

    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape" && onEscape != null) {
        event.stopPropagation();
        onEscape();
        return;
      }
      if (event.key !== "Tab") {
        return;
      }
      const items = Array.from(node.querySelectorAll<HTMLElement>(FOCUSABLE));
      if (items.length === 0) {
        event.preventDefault();
        node.focus();
        return;
      }
      const firstItem = items[0];
      const lastItem = items[items.length - 1];
      const active = document.activeElement;
      if (event.shiftKey && (active === firstItem || active === node)) {
        event.preventDefault();
        lastItem?.focus();
      } else if (!event.shiftKey && active === lastItem) {
        event.preventDefault();
        firstItem?.focus();
      }
    };

    document.addEventListener("keydown", onKeyDown, true);
    return () => {
      document.removeEventListener("keydown", onKeyDown, true);
      if (previouslyFocused != null && previouslyFocused.isConnected) {
        previouslyFocused.focus();
      }
    };
  }, [ref, onEscape]);
}
