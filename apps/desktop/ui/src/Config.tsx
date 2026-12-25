import { sdcKey } from "./rtlTools";
import { AnalogSetup } from "./AnalogSetup";
import { Splitter } from "./Splitter";
import { useState } from "react";
import { Copy, FileCode2, RotateCcw, SlidersHorizontal } from "lucide-react";
import type { ConfigField, ConfigSchema, GeneratedConfigBundle, ProjectManifest } from "./contracts/protocol";

function Field({
  field: f,
  value,
  update,
}: {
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
    const limits = { min: t.min ?? undefined, max: t.max ?? undefined };
    return (
      <div className="numeric">
        {value != null && t.min != null && t.max != null && (
          <input
            type="range"
            {...limits}
            step={step}
            value={Number(value)}
            aria-label={f.label + " slider"}
            onChange={(e) => {
              setDraft(undefined);
              update(e.target.valueAsNumber);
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
          onBlur={() => setDraft(undefined)}
        />
        {f.unit && <small>{f.unit}</small>}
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
  if (t.type === "file_list")
    return (
      <textarea
        {...attrs}
        placeholder="One path per line"
        value={draft ?? (Array.isArray(value) ? value.join("\n") : "")}
        onChange={(e) => {
          setDraft(e.target.value);
          update(e.target.value.split("\n").filter(Boolean));
        }}
        onBlur={() => setDraft(undefined)}
      />
    );
  return <input {...attrs} value={String(value ?? "")} onChange={(e) => update(e.target.value)} />;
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
  disabled,
  pending,
}: {
  schema: ConfigSchema;
  project: ProjectManifest;
  bundle: GeneratedConfigBundle | null;
  topError: string;
  updateTop: (name: string) => void;
  updateSetup: (value: ProjectManifest["analog_setup"]) => void;
  rename: (name: string) => void;
  modules: string[];
  scanTools?: React.ReactNode;
  update: (config: ProjectManifest["config"]) => void;
  disabled: boolean;
  pending: boolean;
}) {
  const sdc = project.config[sdcKey(project)];
  const [advanced, setAdvanced] = useState(false);
  const [revision, reset] = useState(0);
  return (
    <div className="config">
      <div>
        <div className="strip">
          <SlidersHorizontal /> Flow parameters
          <label className="push">
            <input type="checkbox" checked={advanced} onChange={() => setAdvanced(!advanced)} /> Advanced
          </label>
          <button
            title="Reset every flow parameter to its default"
            disabled={disabled}
            onClick={() => {
              if (!window.confirm("Reset all flow parameters to their defaults? This also clears linked constraint files.")) return;
              update({});
              reset(revision + 1);
            }}
          >
            <RotateCcw />Reset defaults
          </button>
        </div>
        {scanTools}
        <fieldset disabled={disabled} key={revision}>
          <section className="top-module">
            <div className="field">
              <label htmlFor="project-name">Project Name</label>
              <input id="project-name" value={project.name} onChange={e => rename(e.target.value)} />
            </div>
            <div className="field">
              <label htmlFor="design-top">Top Module <b aria-hidden="true">*</b></label>
              <input id="design-top" list="detected-modules" required spellCheck={false} autoComplete="off"
                value={project.top_module} aria-invalid={!!topError}
                aria-describedby={topError ? "design-top-error" : undefined}
                onChange={e => updateTop(e.target.value)} />
            </div>
            <datalist id="detected-modules">
              {modules.map(name => <option key={name} value={name} />)}
            </datalist>
            {topError && <small id="design-top-error" className="red" role="alert">{topError}</small>}
          </section>
          {project.backend_id === "spice" && <AnalogSetup {...{ project, schema }} update={updateSetup} />}
          {schema.sections.filter(s => advanced || s.fields.some(f => !f.advanced)).map((section) => (
            <section key={section.id}>
              <h3>{section.title}</h3>
              <p>{section.description}</p>
              {section.fields
                .filter((f) => advanced || !f.advanced)
                .map((f) => (
                  <div className="field" key={f.key}>
                    <span title={f.description}>
                      {f.label}
                      {f.required && <b> *</b>}
                    </span>
                    <Field
                      field={f}
                      value={project.config[f.key] ?? f.default_value}
                      update={(v) => {
                        const next = { ...project.config, [f.key]: v };
                        if (v === undefined) delete next[f.key];
                        update(next);
                      }}
                    />
                    {["CLOCK_PERIOD", "clock_period_ns"].includes(f.key) && typeof sdc === "string" && sdc.trim() &&
                      <small className="amber sdc-note">Clock Period is overridden by the custom SDC file · {sdc}</small>}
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
        {project.backend_id === "spice" && project.analog_setup &&
          <Preview name="Project · analog_setup" text={JSON.stringify(project.analog_setup, null, 2)} />}
        {bundle &&
          Object.entries(bundle.files).map(([name, text]) => <Preview key={name} name={name} text={text} />)}
      </div>
    </div>
  );
}
