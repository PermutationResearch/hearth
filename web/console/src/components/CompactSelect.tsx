import { Listbox, ListboxButton, ListboxOption, ListboxOptions } from "@headlessui/react";
import { Check, ChevronDown, type LucideIcon } from "lucide-react";

export interface CompactOption { value: string; label: string; disabled?: boolean; description?: string }

/** A compact, keyboard-operable composer selector with an in-app menu. */
export function CompactSelect({ label, value, options, onChange, icon: Icon, disabled = false, prefix, menuHeading }: {
  label: string; value: string; options: CompactOption[]; onChange: (value: string) => void; icon: LucideIcon; disabled?: boolean; prefix?: string; menuHeading?: string;
}) {
  const selected = options.find(option => option.value === value);
  return <Listbox value={value} onChange={onChange} disabled={disabled}>
    <ListboxButton className="compact-select-trigger" aria-label={`${label}: ${selected?.label ?? "Unavailable"}`}>
      <Icon size={14} aria-hidden="true" />{prefix && <span className="compact-select-prefix">{prefix}</span>}<span>{selected?.label ?? "Unavailable"}</span><ChevronDown size={13} aria-hidden="true" />
    </ListboxButton>
    <ListboxOptions anchor="bottom start" className="compact-select-menu" aria-label={label}>
      {menuHeading && <div className="compact-select-heading" aria-hidden="true">{menuHeading}</div>}
      {options.map(option => <ListboxOption key={option.value} value={option.value} disabled={option.disabled} aria-label={[option.label, option.description].filter(Boolean).join(", ")} className="compact-select-option">
        <span className="compact-select-option-label">{option.label}{option.description && <small>{option.description}</small>}</span><Check size={14} className="compact-select-check" aria-hidden="true" />
      </ListboxOption>)}
    </ListboxOptions>
  </Listbox>;
}
