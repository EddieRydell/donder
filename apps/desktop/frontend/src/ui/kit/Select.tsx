import * as DropdownMenu from "@radix-ui/react-dropdown-menu";
import { Check, ChevronDown, Search, type LucideIcon } from "lucide-react";
import { forwardRef, useContext, useEffect, useMemo, useRef, useState, type ButtonHTMLAttributes, type KeyboardEvent } from "react";
import { createPortal } from "react-dom";
import { THEME_METRICS } from "../../theme";
import { OverlayPortal } from "../OverlayPortal";
import { MenuButton, type MenuEntry } from "./Menu";

export type SelectOption<T extends string> = {
  value: T;
  label: string;
  icon?: LucideIcon;
  disabled?: boolean;
  /** Optional secondary right-aligned metadata (used by searchable selects). */
  detail?: string;
  /** Optional subtle tag pill (used by searchable selects). */
  tag?: string;
};

type SelectProps<T extends string> = {
  value: T;
  options: readonly SelectOption<T>[];
  onChange: (value: T) => void;
  /** The accessible name. */
  name: string;
  disabled?: boolean;
  invalid?: boolean;
  className?: string;
  /** Render a filterable popover listbox instead of a flat menu (for long option lists). */
  searchable?: boolean;
  searchPlaceholder?: string;
};

/** The app's choice control: a compact button that opens a checked menu, or a searchable listbox. */
export function Select<T extends string>({
  value,
  options,
  onChange,
  name,
  disabled = false,
  invalid = false,
  className,
  searchable = false,
  searchPlaceholder = "Filter…"
}: SelectProps<T>) {
  const container = useContext(OverlayPortal);
  if (searchable) {
    return (
      <SearchableSelect
        value={value}
        options={options}
        onChange={onChange}
        name={name}
        disabled={disabled}
        invalid={invalid}
        {...(className === undefined ? {} : { className })}
        searchPlaceholder={searchPlaceholder}
      />
    );
  }
  const current = options.find((option) => option.value === value);
  return <DropdownMenu.Root modal={false}>
    <DropdownMenu.Trigger asChild disabled={disabled}>
      <SelectTrigger label={current?.label ?? value} icon={current?.icon} className={className} aria-label={name} aria-invalid={invalid} />
    </DropdownMenu.Trigger>
    <DropdownMenu.Portal container={container}>
      <DropdownMenu.Content className="menu-content" align="start" sideOffset={THEME_METRICS.popoverOffset}>
        <DropdownMenu.RadioGroup value={value} onValueChange={(next) => { onChange(next as T); }}>
          {options.map((option) => {
            const OptionIcon = option.icon;
            return <DropdownMenu.RadioItem key={option.value} value={option.value} disabled={option.disabled ?? false} className="menu-item kit-menu-check-item">
              <DropdownMenu.ItemIndicator className="kit-menu-indicator"><Check size={THEME_METRICS.iconSizeExtraSmall} /></DropdownMenu.ItemIndicator>
              {OptionIcon !== undefined && <OptionIcon size={THEME_METRICS.iconSizeSmall} aria-hidden />}
              <span>{option.label}</span>
            </DropdownMenu.RadioItem>;
          })}
        </DropdownMenu.RadioGroup>
      </DropdownMenu.Content>
    </DropdownMenu.Portal>
  </DropdownMenu.Root>;
}

const MAX_POPOVER_HEIGHT = 300;
const MIN_POPOVER_WIDTH = 260;

function SearchableSelect<T extends string>({
  value,
  options,
  onChange,
  name,
  disabled,
  invalid,
  className,
  searchPlaceholder
}: {
  value: T;
  options: readonly SelectOption<T>[];
  onChange: (value: T) => void;
  name: string;
  disabled: boolean;
  invalid: boolean;
  className?: string;
  searchPlaceholder: string;
}) {
  const portalContainer = useContext(OverlayPortal);
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [highlighted, setHighlighted] = useState(0);
  const [position, setPosition] = useState({ top: 0, left: 0, width: MIN_POPOVER_WIDTH });
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const popoverRef = useRef<HTMLDivElement | null>(null);
  const inputRef = useRef<HTMLInputElement | null>(null);

  const current = useMemo(() => options.find((option) => option.value === value), [options, value]);
  const filtered = useMemo(() => {
    const needle = query.trim().toLowerCase();
    if (needle === "") return options;
    return options.filter((option) => option.label.toLowerCase().includes(needle));
  }, [options, query]);
  const activeHighlight = Math.min(highlighted, Math.max(0, filtered.length - 1));

  useEffect(() => {
    if (!open) return;
    const updatePosition = () => {
      const rect = triggerRef.current?.getBoundingClientRect();
      if (rect === undefined) return;
      const width = Math.max(rect.width, MIN_POPOVER_WIDTH);
      const gap = THEME_METRICS.popoverGap;
      const below = rect.bottom + gap;
      const above = rect.top - MAX_POPOVER_HEIGHT - gap;
      const top = below + MAX_POPOVER_HEIGHT > window.innerHeight - THEME_METRICS.popoverOffset
        ? Math.max(THEME_METRICS.popoverOffset, above)
        : below;
      const left = Math.max(
        THEME_METRICS.popoverOffset,
        Math.min(rect.left, window.innerWidth - width - THEME_METRICS.popoverOffset)
      );
      setPosition({ top, left, width });
    };
    const onMouseDown = (event: MouseEvent) => {
      const target = event.target as Node;
      if (triggerRef.current?.contains(target) === true || popoverRef.current?.contains(target) === true) return;
      setOpen(false);
    };
    const onKeyDown = (event: globalThis.KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        setOpen(false);
        triggerRef.current?.focus();
      }
    };
    updatePosition();
    requestAnimationFrame(() => { inputRef.current?.focus(); });
    window.addEventListener("mousedown", onMouseDown);
    window.addEventListener("keydown", onKeyDown, true);
    window.addEventListener("resize", updatePosition);
    window.addEventListener("scroll", updatePosition, true);
    return () => {
      window.removeEventListener("mousedown", onMouseDown);
      window.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("resize", updatePosition);
      window.removeEventListener("scroll", updatePosition, true);
    };
  }, [open]);

  const choose = (option: SelectOption<T>) => {
    if (option.disabled === true) return;
    onChange(option.value);
    setOpen(false);
    setQuery("");
    triggerRef.current?.focus();
  };

  const onInputKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === "ArrowDown") {
      event.preventDefault();
      setHighlighted((prev) => Math.min(filtered.length - 1, prev + 1));
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      setHighlighted((prev) => Math.max(0, prev - 1));
    } else if (event.key === "Enter") {
      event.preventDefault();
      const target = filtered[activeHighlight];
      if (target !== undefined) choose(target);
    }
  };

  const triggerLabel = current === undefined
    ? value
    : current.detail === undefined ? current.label : `${current.label} (${current.detail})`;

  return <>
    <SelectTrigger
      ref={triggerRef}
      label={triggerLabel}
      icon={current?.icon}
      className={className}
      aria-label={name}
      aria-expanded={open}
      aria-haspopup="listbox"
      aria-invalid={invalid}
      disabled={disabled}
      onClick={() => {
        setOpen((prev) => {
          if (!prev) {
            setQuery("");
            setHighlighted(0);
          }
          return !prev;
        });
      }}
    />
    {open && createPortal(
      <div
        ref={popoverRef}
        className="kit-select-popover"
        style={{ top: position.top, left: position.left, width: position.width }}
      >
        <div className="kit-select-search">
          <Search size={THEME_METRICS.iconSizeExtraSmall} aria-hidden />
          <input
            ref={inputRef}
            type="text"
            value={query}
            placeholder={searchPlaceholder}
            aria-label={searchPlaceholder}
            onChange={(event) => {
              setQuery(event.target.value);
              setHighlighted(0);
            }}
            onKeyDown={onInputKeyDown}
          />
        </div>
        <div className="kit-select-options" role="listbox" aria-label={name}>
          {filtered.length === 0 ? (
            <div className="kit-select-empty">No matches</div>
          ) : (
            filtered.map((option, index) => {
              const selected = option.value === value;
              return (
                <button
                  key={option.value}
                  type="button"
                  role="option"
                  aria-selected={selected}
                  disabled={option.disabled ?? false}
                  className={index === activeHighlight ? "kit-select-option is-highlighted" : "kit-select-option"}
                  onMouseEnter={() => { setHighlighted(index); }}
                  onClick={() => { choose(option); }}
                >
                  <span className="kit-select-option-check" aria-hidden>
                    {selected && <Check size={THEME_METRICS.iconSizeExtraSmall} />}
                  </span>
                  <span className="kit-select-option-name">{option.label}</span>
                  {option.tag !== undefined && <span className="kit-select-option-tag">{option.tag}</span>}
                  {option.detail !== undefined && <span className="kit-select-option-detail">{option.detail}</span>}
                </button>
              );
            })
          )}
        </div>
      </div>,
      portalContainer ?? window.document.body
    )}
  </>;
}

type SelectTriggerProps = Omit<ButtonHTMLAttributes<HTMLButtonElement>, "children"> & { label: string; icon?: LucideIcon | undefined };

/** The closed look of a choice control: the current choice and a chevron. */
const SelectTrigger = forwardRef<HTMLButtonElement, SelectTriggerProps>(function SelectTrigger({ label, icon: Icon, className, ...rest }, ref) {
  return <button ref={ref} type="button" className={["kit-select", className].filter(Boolean).join(" ")} {...rest}>
    {Icon !== undefined && <Icon size={THEME_METRICS.iconSizeSmall} aria-hidden />}
    <span className="kit-select-value">{label}</span>
    <ChevronDown size={THEME_METRICS.iconSizeExtraSmall} aria-hidden />
  </button>;
});

/** A choice control whose choices are a menu tree, such as definitions in their folders. */
export function MenuSelect({ label, name, entries, disabled = false }: { label: string; name: string; entries: MenuEntry[]; disabled?: boolean }) {
  return <MenuButton entries={entries}>
    <SelectTrigger label={label} aria-label={name} disabled={disabled} />
  </MenuButton>;
}
