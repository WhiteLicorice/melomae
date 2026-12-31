// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import { useRef, type KeyboardEvent } from "react";

export interface SegmentedOption<T extends string> {
  value: T;
  label: string;
  ariaLabel?: string;
  disabled?: boolean;
}

interface SegmentedControlProps<T extends string> {
  id?: string;
  ariaLabel?: string;
  ariaLabelledBy?: string;
  ariaDescribedBy?: string;
  options: ReadonlyArray<SegmentedOption<T>>;
  value: T;
  disabled?: boolean;
  busy?: boolean;
  onChange: (value: T) => void;
}

export function SegmentedControl<T extends string>({
  id,
  ariaLabel,
  ariaLabelledBy,
  ariaDescribedBy,
  options,
  value,
  disabled = false,
  busy = false,
  onChange,
}: SegmentedControlProps<T>) {
  const refs = useRef<Array<HTMLButtonElement | null>>([]);

  const enabledIndices = options
    .map((option, index) => (disabled || option.disabled ? -1 : index))
    .filter((index) => index >= 0);

  const selectedIndex = options.findIndex((option) => option.value === value);
  const focusableIndex =
    selectedIndex >= 0 && !disabled && !options[selectedIndex]?.disabled
      ? selectedIndex
      : (enabledIndices[0] ?? -1);

  const selectAt = (index: number) => {
    const option = options[index];
    if (!option || disabled || option.disabled) {
      return;
    }
    refs.current[index]?.focus();
    if (option.value !== value) {
      onChange(option.value);
    }
  };

  const handleKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (busy || enabledIndices.length === 0) {
      return;
    }
    const activeIndex = refs.current.findIndex(
      (node) => node === document.activeElement,
    );
    const currentPos = Math.max(
      0,
      enabledIndices.indexOf(activeIndex >= 0 ? activeIndex : focusableIndex),
    );

    if (event.key === "ArrowRight" || event.key === "ArrowDown") {
      event.preventDefault();
      if (event.repeat) {
        return;
      }
      selectAt(enabledIndices[(currentPos + 1) % enabledIndices.length]);
    } else if (event.key === "ArrowLeft" || event.key === "ArrowUp") {
      event.preventDefault();
      if (event.repeat) {
        return;
      }
      selectAt(
        enabledIndices[
          (currentPos - 1 + enabledIndices.length) % enabledIndices.length
        ],
      );
    } else if (event.key === "Home") {
      event.preventDefault();
      if (event.repeat) {
        return;
      }
      selectAt(enabledIndices[0]);
    } else if (event.key === "End") {
      event.preventDefault();
      if (event.repeat) {
        return;
      }
      selectAt(enabledIndices[enabledIndices.length - 1]);
    }
  };

  return (
    <div
      id={id}
      role="radiogroup"
      aria-label={ariaLabel}
      aria-labelledby={ariaLabelledBy}
      aria-describedby={ariaDescribedBy}
      className="segmented"
      onKeyDown={handleKeyDown}
    >
      {options.map((option, index) => {
        const selected = option.value === value;
        const optionDisabled = disabled || option.disabled === true;
        return (
          <button
            key={option.value}
            ref={(node) => {
              refs.current[index] = node;
            }}
            type="button"
            role="radio"
            aria-label={option.ariaLabel}
            aria-checked={selected}
            disabled={optionDisabled}
            aria-disabled={busy && !optionDisabled ? "true" : undefined}
            tabIndex={index === focusableIndex ? 0 : -1}
            className={
              selected
                ? "segmented-option segmented-option-active"
                : "segmented-option"
            }
            onClick={() => {
              if (!busy && !optionDisabled && option.value !== value) {
                onChange(option.value);
              }
            }}
          >
            {option.label}
          </button>
        );
      })}
    </div>
  );
}
