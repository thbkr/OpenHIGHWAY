import { FileBrowse } from "./FileBrowse";
import { appendFiles, configSlot } from "./filePick";
import type { OpenHighwayClient } from "./transport/client";
import { sdcKey } from "./rtlTools";
import { AnalogSetup } from "./AnalogSetup";
import { AnalogTopCell, hasAnalogTop } from "./AnalogTopCell";
import { SpecNames } from "./SpecNames";
import { useCircuits } from "./useCircuits";
import { requiresTopModule } from "./hdl";
import { configValue, isDieArea, projectBounds } from "./floorplan";
import { BoundsSync } from "./BoundsSync";
import { CoreNotice } from "./CoreNotice";
import { Splitter } from "./Splitter";
import { useState, useLayoutEffect, useRef } from "react";
import { Copy, FileCode2, RotateCcw, SlidersHorizontal } from "lucide-react";
import type { ConfigField, ConfigSchema, GeneratedConfigBundle, ProjectManifest } from "./contracts/protocol";

function Field({
  client,
  field: f,
  value,
  update,
}: {
  client: OpenHighwayClient;
  field: ConfigField;
  value: unknown;
  update: (v: unknown) => void;
}) {
  const t = f.field_type;
  const [draft, setDraft] = useState<string>();
  const attrs = { "aria-label": f.label, required: f.required, title: f.description };
  if (t.type === "enum")
    return (
      <select {...attrs} value={String(value)} onChange={(e) => update(e.target.value)}>
        {t.options.map((o) => (
          <option key={o.value} value={o.value}>
            {o.label}
          </option>
        ))}
      </select>
    );
  if (t.type === "boolean")
    return (
      <input
        {...attrs}
        required={false}
        type="checkbox"
        checked={Boolean(value)}
        onChange={(e) => update(e.target.checked)}
      />
    );
  if (t.type === "integer" || t.type === "float") {
    const step = t.type === "integer" ? 1 : (t.step ?? "any");
    const clock = ["clock_period_ns", "CLOCK_PERIOD"].includes(f.key) && Number(t.min) > 0;
    const invalid = draft != null && draft !== "" &&
      (+draft < (t.min ?? -Infinity) || +draft > (t.max ?? Infinity));
    const limits = { min: t.min ?? undefined, max: t.max ?? undefined };
    return (
      <div className="numeric">
        {value != null && t.min != null && t.max != null && (
          <input
            type="range"
            {...(clock ? { min: Math.log(t.min), max: Math.log(t.max) } : limits)}
            step={clock ? "any" : step}
            value={clock ? Math.log(Math.max(t.min, Number(value))) : Number(value)}
            aria-valuetext={clock ? value + " ns" : undefined}
            aria-label={f.label + " slider"}
            onChange={(e) => {
              setDraft(undefined);
              const n = e.target.valueAsNumber;
              update(clock ? +Math.exp(n).toPrecision(4) : n);
            }}
          />
        )}
        <input
          {...attrs}
          type="number"
          {...limits}
          step={t.type === "integer" ? 1 : "any"}
          value={draft ?? String(value ?? "")}
          onChange={(e) => {
            setDraft(e.target.value);
            if (!f.required && !e.target.value && !e.target.validity.badInput) update(undefined);
            else if (e.target.validity.valid && Number.isFinite(e.target.valueAsNumber))
              update(e.target.valueAsNumber);
          }}
          aria-invalid={invalid}
          onBlur={() => { if (!invalid) setDraft(undefined); }}
        />
        {f.unit && <small>{f.unit}</small>}
        {invalid && <small className="red range-error" role="alert">Allowed range: {t.min ?? "−∞"}–{t.max ?? "∞"}</small>}
      </div>
    );
  }
  if (t.type === "key_value_map")
    return (
      <textarea
        {...attrs}
        value={draft ?? JSON.stringify(value ?? {}, null, 2)}
        onChange={(e) => {
          setDraft(e.target.value);
          try {
            const object = JSON.parse(e.target.value);
            if (object && typeof object === "object" && !Array.isArray(object)) update(object);
          } catch {
            /* Keep incomplete JSON local to the field. */
          }
        }}
        onBlur={() => setDraft(undefined)}
      />
    );
  const slot = configSlot(f);
  const input = <input {...attrs} value={String(value ?? "")} onChange={e => update(e.target.value)} />;
  if (!slot) return input;
  const files = Array.isArray(value) ? value : [];
  return <div className="file-field">
    {slot.multiple ? <textarea {...attrs} placeholder="One path per line"
      value={draft ?? files.join("\n")} onChange={e => {
        setDraft(e.target.value);
        update(e.target.value.split("\n").filter(Boolean));
      }} onBlur={() => setDraft(undefined)} /> : input}
    <FileBrowse client={client} slot={slot} apply={paths => update(slot.multiple ? appendFiles(files, paths) : paths[0])} />
  </div>;
}

function Preview({ name, text }: { name: string; text: string }) {
  const [result, setResult] = useState("");
  return (
    <section>
      <div className="strip">
        <FileCode2 className="purple" />
        {name}
        <small className="push">{result}</small>
        <button
          title="Copy file"
          onClick={async () => {
            try {
              await navigator.clipboard.writeText(text);
              setResult("Copied");
            } catch {
              setResult("Clipboard unavailable");
            }
            setTimeout(() => setResult(""), 2000);
          }}
        >
          <Copy />
        </button>
      </div>
      <pre>
        {text
          .trimEnd()
          .split("\n")
          .map((line, i) => (
            <div key={i} className={line.startsWith("#") ? "muted" : ""}>
              <span>{i + 1}</span>
              {line}
            </div>
          ))}
      </pre>
    </section>
  );
}

export function Config({
  focusField,
  sourceSaves,
  client,
  schema,
  project,
  bundle,
  topError,
  updateTop,
  updateSetup,
  rename,
  modules,
  scanTools,
  update,
  sync,
  disabled,
  pending,
}: {
  client: OpenHighwayClient;
  focusField?: { key: string };
  /** Counts the source files saved here, which can declare measurements and circuits. */
  sourceSaves: number;
  schema: ConfigSchema;
  project: ProjectManifest;
  bundle: GeneratedConfigBundle | null;
  topError: string;
  updateTop: (name: string) => void;
  updateSetup: (value: ProjectManifest["analog_setup"]) => void;
  rename: (name: string) => void;
  modules: string[];
  scanTools?: React.ReactNode;
  /** `before` is the project from before the field was edited, if that matters to the edit. */
  update: (config: ProjectManifest["config"], before?: ProjectManifest) => void;
  /** Settle die and core bounds that differ from the floorplan. */
  sync: (project: ProjectManifest) => void;
  disabled: boolean;
  pending: boolean;
}) {
  const sdc = project.config[sdcKey(project)];
  const [advanced, setAdvanced] = useState(false);
  const form = useRef<HTMLDivElement>(null);
  const [blank, setBlank] = useState<string>();
  const focused = useRef<typeof focusField>(undefined);
  useLayoutEffect(() => {
    if (!focusField || focused.current === focusField || disabled) return;
    const key = focusField.key;
    if (!advanced && schema.sections.some(s => s.fields.some(f => f.key === key && f.advanced))) {
      setAdvanced(true);
      return;
    }
    const input = form.current?.querySelector<HTMLElement>(key === "top_module" ? "#design-top" :
      '[data-config-key="' + CSS.escape(key) + '"] :is(input:not([type=range]),textarea,select)');
    input?.scrollIntoView({ block: "center" });
    input?.focus();
    focused.current = focusField;
  }, [focusField, schema, advanced, disabled]);
  const [revision, reset] = useState(0);
  const [resizing, setResizing] = useState<ProjectManifest>();
  const spice = project.backend_id === "spice";
  const circuits = useCircuits(client, project.source_files, sourceSaves, spice);
  // Clearing the name must not take the field away.
  const analogTop = useRef(false);
  analogTop.current ||= hasAnalogTop(project);
  return (
    <div ref={form} className="config">
      <div>
        <div className="strip">
          <SlidersHorizontal /> Flow parameters
          <label className="push">
            <input type="checkbox" checked={advanced} onChange={() => setAdvanced(!advanced)} /> Advanced
          </label>
          <button
            title="Reset this backend’s flow parameters to their defaults"
            disabled={disabled}
            onClick={() => {
              if (!window.confirm("Reset this backend’s flow parameters to their defaults? This also clears its linked constraint files.")) return;
              update({});
              reset(revision + 1);
            }}
          >
            <RotateCcw />Reset defaults
          </button>
        </div>
        {scanTools}
        <BoundsSync project={project} disabled={disabled} apply={sync} />
        <fieldset disabled={disabled} key={revision}>
          <section className="top-module">
            <div className="field">
              <label htmlFor="project-name">Project Name</label>
              <input id="project-name" required value={blank ?? project.name} aria-invalid={blank != null}
                onChange={e => {
                  const name = e.target.value;
                  setBlank(name.trim() ? undefined : name);
                  if (name.trim()) rename(name);
                }} />
              {blank != null && <small className="red" role="alert">Enter a project name.</small>}
            </div>
            <div className="field">
              <label htmlFor="design-top">Top Module {requiresTopModule(project) && <b aria-hidden="true">*</b>}</label>
              <input id="design-top" autoFocus={focusField?.key === "top_module"} list="detected-modules" required={requiresTopModule(project)} spellCheck={false} autoComplete="off"
                value={project.top_module} aria-invalid={!!topError}
                aria-describedby={topError ? "design-top-error" : undefined}
                onChange={e => updateTop(e.target.value)} />
            </div>
            <datalist id="detected-modules">
              {modules.map(name => <option key={name} value={name} />)}
            </datalist>
            {topError && <small id="design-top-error" className="red" role="alert">{topError}</small>}
            {spice && analogTop.current && <AnalogTopCell {...{ project, circuits }} update={updateSetup} />}
          </section>
          {spice && <AnalogSetup files={circuits?.files} {...{ project, schema }} update={updateSetup} />}
          {schema.sections.filter(s => advanced || s.fields.some(f => !f.advanced)).map((section) => (
            <section key={section.id}>
              <h3>{section.title}</h3>
              <p>{section.description}</p>
              {section.fields
                .filter((f) => advanced || !f.advanced)
                .map((f) => (
                  <div className="field" key={f.key} data-config-key={f.key}
                    onFocus={isDieArea(project, f.key) ? () => setResizing(project) : undefined}>
                    <span title={f.description}>
                      {f.label}
                      {f.required && <b> *</b>}
                    </span>
                    <Field client={client}
                      field={f}
                      value={configValue(project, f.key) ?? f.default_value}
                      update={(v) => {
                        const next = { ...project.config, [f.key]: v };
                        if (v === undefined) delete next[f.key];
                        update(next, isDieArea(project, f.key) ? resizing : undefined);
                      }}
                    />
                    {isDieArea(project, f.key) && resizing?.id === project.id &&
                      <CoreNotice before={projectBounds(resizing)} now={projectBounds(project)} />}
                    {["CLOCK_PERIOD", "clock_period_ns"].includes(f.key) && typeof sdc === "string" && sdc.trim() &&
                      <small className="amber sdc-note">Clock Period is overridden by the custom SDC file · {sdc}</small>}
                    {spice && f.key === "specs" && <SpecNames {...{ project, circuits }} specs={project.config.specs}
                      update={specs => update({ ...project.config, specs })} />}
                  </div>
                ))}
            </section>
          ))}
        </fieldset>
      </div>
      <Splitter pane="config" />
      <div className="preview">
        <div className="strip">
          Generated files <small className="push">{pending ? "Updating…" : "Read only"}</small>
        </div>
        {spice && project.analog_setup &&
          <Preview name="Project · analog_setup" text={JSON.stringify(project.analog_setup, null, 2)} />}
        {bundle &&
          Object.entries(bundle.files).map(([name, text]) => <Preview key={name} name={name} text={text} />)}
      </div>
    </div>
  );
}
