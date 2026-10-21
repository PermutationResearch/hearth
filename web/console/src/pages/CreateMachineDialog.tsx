import { useState } from "react";
import { useNavigate } from "react-router";
import { Dialog } from "../components/Dialog";
import { ErrorNote } from "../components/ErrorNote";
import { Field } from "../components/Field";
import { type CreateForm, createBody } from "../format";
import { useCreateMachine, useImages, useTemplates } from "../queries";

export function CreateMachineDialog({ team, open, onClose }: { team: string; open: boolean; onClose: () => void }) {
  return (
    <Dialog open={open} onClose={onClose} title="New machine">
      <CreateForm team={team} onClose={onClose} />
    </Dialog>
  );
}

function CreateForm({ team, onClose }: { team: string; onClose: () => void }) {
  const images = useImages(true);
  // A member who may not list templates still gets the public images.
  const templates = useTemplates(team, true);
  const create = useCreateMachine(team);
  const navigate = useNavigate();
  const [form, setForm] = useState<CreateForm>({ name: "", image: "", vcpus: "2", mem_mib: "1024", disk_gib: "" });
  const [touched, setTouched] = useState(false);
  const names = [...new Map((images.data ?? []).map((i) => [i.name, i])).values()];
  const ready = (templates.data ?? []).filter((t) => t.hosts.length > 0);
  // One choice: "image:<name>" or "template:<name>", since the two may share a name.
  const chosen = form.template ? `template:${form.template}` : form.image ? `image:${form.image}` : names[0] ? `image:${names[0].name}` : "";
  const [kind, value] = chosen ? [chosen.slice(0, chosen.indexOf(":")), chosen.slice(chosen.indexOf(":") + 1)] : ["", ""];
  const { body, errors } = createBody({ ...form, image: kind === "image" ? value : "", template: kind === "template" ? value : undefined });
  const choose = (e: { target: { value: string } }) => {
    const v = e.target.value;
    const name = v.slice(v.indexOf(":") + 1);
    setForm(v.startsWith("template:") ? { ...form, image: "", template: name } : { ...form, image: name, template: undefined });
  };
  const set = (k: keyof CreateForm) => (e: { target: { value: string } }) => setForm({ ...form, [k]: e.target.value });
  const show = (k: keyof CreateForm) => (touched || form[k] !== "") && errors[k];

  return (
    <form
      noValidate
      onSubmit={(e) => {
        e.preventDefault();
        setTouched(true);
        if (!body) return;
        create.mutate(body, {
          onSuccess: (m) => {
            onClose();
            navigate(`/machines/${encodeURIComponent(team)}/${encodeURIComponent(m.name)}`);
          },
        });
      }}
    >
      <Field label="Name" error={show("name")} hint={`${form.name || "name"}.${team}.hearth`}>
        <input value={form.name} onChange={set("name")} data-autofocus autoComplete="off" spellCheck={false} className="mono" />
      </Field>
      <Field label="Image" error={(touched && errors.image) || (images.error ? "Couldn't list images." : undefined)}>
        <select value={chosen} onChange={choose} disabled={!images.data}>
          {names.length === 0 && ready.length === 0 && <option value="">{images.isPending ? "Loading…" : "No images on any host"}</option>}
          <optgroup label="Images">
            {names.map((i) => (
              <option key={i.name} value={`image:${i.name}`}>
                {i.name} ({i.os}, {i.size_gib} GiB)
              </option>
            ))}
          </optgroup>
          {ready.length > 0 && (
            <optgroup label={`Templates of ${team}`}>
              {ready.map((t) => (
                <option key={t.name} value={`template:${t.name}`}>
                  {t.name} ({t.os}, {t.size_gib} GiB)
                </option>
              ))}
            </optgroup>
          )}
        </select>
      </Field>
      <div className="row">
        <Field label="vCPUs" error={show("vcpus")}>
          <input inputMode="numeric" value={form.vcpus} onChange={set("vcpus")} />
        </Field>
        <Field label="Memory (MiB)" error={show("mem_mib")}>
          <input inputMode="numeric" value={form.mem_mib} onChange={set("mem_mib")} />
        </Field>
        <Field label="Disk (GiB)" error={show("disk_gib")} hint="Empty: the image's size">
          <input inputMode="numeric" value={form.disk_gib} onChange={set("disk_gib")} />
        </Field>
      </div>
      {create.error && <ErrorNote error={create.error} what={`team ${team}`} />}
      <footer className="dialog-foot">
        <button type="button" className="secondary" onClick={onClose}>
          Cancel
        </button>
        <button type="submit" disabled={create.isPending}>
          {create.isPending ? "Creating…" : "Create"}
        </button>
      </footer>
    </form>
  );
}
