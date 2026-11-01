import { Listbox, ListboxButton, ListboxOption, ListboxOptions } from "@headlessui/react";
import { Check, ChevronDown, type LucideIcon } from "lucide-react";

export interface CompactOption { value: string; label: string; disabled?: boolean }

/** A compact, keyboard-operable composer selector with an in-app menu. */
export function CompactSelect({ label, value, options, onChange, icon: Icon, disabled = false }: {
  label: string; value: string; options: CompactOption[]; onChange: (value: string) => void; icon: LucideIcon; disabled?: boolean;
}) {
  const selected = options.find(option => option.value === value);
  return <Listbox value={value} onChange={onChange} disabled={disabled}>
    <ListboxButton className="compact-select-trigger" aria-label={`${label}: ${selected?.label ?? "Unavailable"}`}>
      <Icon size={14} aria-hidden="true" /><span>{selected?.label ?? "Unavailable"}</span><ChevronDown size={13} aria-hidden="true" />
    </ListboxButton>
    <ListboxOptions anchor="bottom start" className="compact-select-menu" aria-label={label}>
      {options.map(option => <ListboxOption key={option.value} value={option.value} disabled={option.disabled} className="compact-select-option">
        <span>{option.label}</span><Check size={14} className="compact-select-check" aria-hidden="true" />
      </ListboxOption>)}
    </ListboxOptions>
  </Listbox>;
}
