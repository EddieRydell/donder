import { useRef, useState, type CSSProperties, type KeyboardEvent } from "react";

type TextFieldProps = {
  value: string;
  onCommit: (value: string) => void;
  /** The accessible name. */
  name: string;
  placeholder?: string;
  multiline?: boolean;
  disabled?: boolean;
  invalid?: boolean;
  /** Commit every keystroke, for a filter that narrows a list as it is typed. */
  live?: boolean;
  autoFocus?: boolean;
  /** Hide what is typed, as for a password; the browser does not offer to fill it. */
  secret?: boolean;
  /** Escape was pressed: the edit was abandoned. */
  onCancel?: () => void;
  /** Submit a live field on Enter without committing anything on blur. */
  onSubmit?: () => void;
  className?: string;
};

/**
 * The app's text control: edits locally, commits on Enter or blur, Escape reverts. It carries the
 * committed text's length, so a layout that sizes it to its content keeps one width while typing.
 */
export function TextField({ value, onCommit, name, placeholder, multiline = false, disabled = false, invalid = false, live = false, autoFocus = false, secret = false, onCancel, onSubmit, className }: TextFieldProps) {
  const [draft, setDraft] = useState<string | null>(null);
  // Escape blurs the field before its reset renders, so the blur must know not to commit.
  const cancelled = useRef(false);
  const shown = draft ?? value;
  const finish = () => {
    if (!cancelled.current && draft !== null && draft !== value) onCommit(draft);
    cancelled.current = false;
    setDraft(null);
  };
  const onKeyDown = (event: KeyboardEvent<HTMLInputElement | HTMLTextAreaElement>) => {
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      cancelled.current = true;
      setDraft(null);
      event.currentTarget.blur();
      onCancel?.();
    } else if (event.key === "Enter" && !event.nativeEvent.isComposing && !(multiline && event.shiftKey)) {
      event.preventDefault();
      if (live && onSubmit !== undefined) onSubmit();
      else event.currentTarget.blur();
    }
  };
  const props = {
    className: ["kit-text", className].filter(Boolean).join(" "),
    style: { "--kit-value-chars": Math.max(value.length, placeholder?.length ?? 0) } as CSSProperties,
    value: shown,
    placeholder,
    disabled,
    autoFocus,
    "aria-label": name,
    "aria-invalid": invalid,
    onChange: (event: { target: { value: string } }) => { if (live) onCommit(event.target.value); else setDraft(event.target.value); },
    onKeyDown,
    onBlur: finish
  };
  return multiline ? <textarea rows={2} {...props} /> : <input spellCheck={false} {...(secret ? { type: "password", autoComplete: "off" } : {})} {...props} />;
}
