/** Two views of one list, as segmented tabs: the first shows what is open,
 * the second everything. */
export function Filter({ all, onChange, labels, name }: { all: boolean; onChange: (all: boolean) => void; labels: [string, string]; name: string }) {
  return (
    <div className="segmented" role="tablist" aria-label={name}>
      {labels.map((label, i) => (
        <button key={label} type="button" role="tab" aria-selected={all === (i === 1)} onClick={() => onChange(i === 1)}>
          {label}
        </button>
      ))}
    </div>
  );
}
