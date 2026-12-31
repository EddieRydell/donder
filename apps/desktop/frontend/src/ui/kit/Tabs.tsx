import type { LucideIcon } from "lucide-react";
import { useRef, type KeyboardEvent } from "react";
import { THEME_METRICS } from "../../theme";

export type TabOption<T extends string> = {
  value: T;
  label: string;
  icon?: LucideIcon;
};

type TabsProps<T extends string> = {
  value: T;
  options: readonly TabOption<T>[];
  onChange: (value: T) => void;
  /** The accessible name of the tab list. */
  name: string;
  /** Stretch tabs evenly across the container (for narrow panels such as inspectors). */
  fill?: boolean;
};

/** A strip of edge-marked tabs that picks which view a panel shows. */
export function Tabs<T extends string>({ value, options, onChange, name, fill = false }: TabsProps<T>) {
  const buttonRefs = useRef<(HTMLButtonElement | null)[]>([]);

  const onKeyDown = (event: KeyboardEvent<HTMLButtonElement>, index: number) => {
    let nextIndex: number | null = null;
    if (event.key === "ArrowRight") nextIndex = (index + 1) % options.length;
    else if (event.key === "ArrowLeft") nextIndex = (index - 1 + options.length) % options.length;
    else if (event.key === "Home") nextIndex = 0;
    else if (event.key === "End") nextIndex = options.length - 1;
    if (nextIndex === null) return;
    const nextOption = options[nextIndex];
    if (nextOption === undefined) return;
    event.preventDefault();
    onChange(nextOption.value);
    buttonRefs.current[nextIndex]?.focus();
  };

  return <div className={fill ? "kit-tabs kit-tabs-fill" : "kit-tabs"} role="tablist" aria-label={name}>
    {options.map((option, index) => {
      const Icon = option.icon;
      const selected = option.value === value;
      return <button
        key={option.value}
        ref={(node) => { buttonRefs.current[index] = node; }}
        type="button"
        role="tab"
        className="kit-tab"
        aria-selected={selected}
        tabIndex={selected ? 0 : -1}
        onClick={() => { onChange(option.value); }}
        onKeyDown={(event) => { onKeyDown(event, index); }}
      >
        {Icon !== undefined && <Icon size={THEME_METRICS.iconSizeExtraSmall} aria-hidden className="kit-tab-icon" />}
        <span>{option.label}</span>
      </button>;
    })}
  </div>;
}
