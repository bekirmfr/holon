// A flow's deploy settings, in the editor's bottom pane (its Settings tab, web-console-L4.md §5.4).
// Two kinds (docs/L4s/one-deploy-plan.md): the flow's own, which its text says and a save keeps
// (its port, taint, never_keep); and its deployment's (limits, the pages it answers, what it can
// run without, what agents may run and read), which a first deploy starts from what the text says
// and are the deployment's from then on: shown as it has them, changed here (the next deploy
// carries the change, or apply sets it at once), kept by a deploy that doesn't change them. What
// its code needs (plain HTTP, private addresses) is inferred from its imports, and shown. And its
// secrets. The deployment is named after the flow, so there is no separate slug.

import { useEffect, useState, type CSSProperties } from "react";
import { alwaysTainted, flowSays, manifestTrigger, neverKeepKeyProblem, taintKeyProblem } from "./holon";
import { useDryRun, type DryRunReport } from "./DryRun";
import { actionsOf, applySettings, deploymentSettings, differencesSaid, fieldOf, LIMITS, settingsKey, textSettings } from "./deploymentSettings";
import { useDialog } from "./Dialog";
import { useCan } from "./can";
import {
  deleteSecret,
  getEnvSecretNames,
  getPermissions,
  getSecretHistory,
  listSecrets,
  previewSecretRollback,
  rollbackSecret,
  setSecret,
  type DeploymentEntry,
  type DeploymentSettings,
  type HostPolicy,
  type Requirements,
  type SecretHistory,
  type SecretInfo,
  type SecretRollbackPreview,
  whyUnread,
} from "./server";
import { historyUnreadableSaid, Said } from "./SecretSaid";

/** A flow's settings as its text says them, saved with it. `port` is for a flow with routes
 *  (unused without one). `requirements`: the limits its text says (`keep`, `limits`) and what its
 *  imports say it can run without (`optional`), where a first deploy starts from. */
export type FlowSettings = {
  port: string;
  requirements?: Requirements;
  /** The web pages from other sites its text says it answers (CORS): `*`, or origins separated
   *  by spaces or commas; blank for none (a browser then refuses them). A first deploy starts
   *  from them. */
  browsers?: string;
  /** Its tags, sorted, as its text writes them (`tags: ["payments"]`): part of the unit it
   *  deploys as, so a binding on one covers it. */
  tags?: string[];
  /** The keys whose values it keeps out of its records (`taint: ["x-api-key"]`), as added, beside
   *  those every flow does: part of the unit it deploys as. */
  taint?: string[];
  /** The keys whose values it never keeps (`never_keep: ["cvc"]`), guarded by where they stand,
   *  whatever their length, none of them tainted too: part of the unit it deploys as. */
  never_keep?: string[];
  /** Its flow line's `deployment` block as the text compiles it (deployment.rs): its defaults,
   *  which the fields above hold too, and its floors and reasons: part of the unit it deploys as. */
  deployment?: unknown;
};

/** A flow's `browsers` setting as the list the server takes. */
export const browsersOf = (settings: { browsers?: string }): string[] => (settings.browsers ?? "").split(/[\s,]+/).filter(Boolean);

/** `requirements` with `limit` set to `text` (blank: back to the host default). */
export function withLimit(requirements: Requirements | undefined, limit: string, text: string): Requirements {
  const limits = { ...(requirements?.limits ?? {}) };
  const n = Number(text);
  if (text.trim() === "" || !Number.isInteger(n) || n < 0) delete limits[limit];
  else limits[limit] = n;
  return { ...requirements, limits };
}
export const DEFAULT_SETTINGS: FlowSettings = { port: "8080" };

const base: CSSProperties = {
  font: "inherit",
  fontSize: 11,
  padding: "3px 8px",
  color: "var(--muted)",
  background: "var(--surface-2)",
  border: "1px solid var(--border)",
  borderRadius: 3,
  cursor: "pointer",
};
const input: CSSProperties = { ...base, color: "var(--ink)", cursor: "text", width: 64 };

/** Where a secret's value comes from, as the row picks it. */
type Kind = "value" | "env" | "vault";
const KINDS: { kind: Kind; label: string; placeholder: (name: string, isSet: boolean) => string; title: string }[] = [
  { kind: "value", label: "value", placeholder: (_, isSet) => (isSet ? "replace…" : "value"), title: "sealed by the server under its master key" },
  {
    kind: "env",
    label: "env",
    placeholder: (name) => `HOLON_SECRET_${name.toUpperCase().replace(/[^A-Z0-9]/g, "_")}`,
    title: "an environment variable of the server's, or its --dotenv file; only HOLON_SECRET_… names",
  },
  { kind: "vault", label: "vault", placeholder: () => "secret/path#field", title: "a HashiCorp Vault KV v2 field, read with the server's VAULT_ADDR / VAULT_TOKEN" },
];

/** The env row's choice that types a name the server didn't list. */
const OTHER = "\u0000other";

const when = (epoch: number) => new Date(epoch * 1000).toLocaleString([], { dateStyle: "short", timeStyle: "short" });
export const sourceLabel = (source: string) => (source === "local" ? "sealed here" : source);

/** A secret's roll back, as its dry run says it: which version comes back, as what, and what is
 *  kept; each value told apart by its fingerprint, as the log marks it, never shown. */
/** `slug` null: the server's own secret. */
export function secretRollbackReport(slug: string | null, name: string, p: SecretRollbackPreview): DryRunReport {
  const mark = (print?: string | null) => (print ? ` #${print}` : "");
  const same = !!p.to_print && p.to_print === p.current_print;
  return {
    title: `Roll back the secret ${name} of ${slug === null ? "the server" : `"${slug}"`} to version ${p.to}?`,
    changes: [`secret ${name}: v${p.current}${mark(p.current_print)} → v${p.version}${mark(p.to_print)}, version ${p.to}'s value${same ? " (the same value)" : ""}`],
    diffs: async () => [
      {
        title: `secret ${name}`,
        legend: "− current now   + current after",
        lines: [
          { sign: "-", text: `v${p.current}${mark(p.current_print)}  current now; kept, and can be rolled back to` },
          { sign: "+", text: `v${p.version}${mark(p.to_print)}  version ${p.to}'s value (${sourceLabel(p.source)})` },
        ],
        whole: true,
        note: `Values are told apart by their fingerprints, as the log marks them (#…), never shown${same ? ": these two are the same value" : ""}.${p.current_print === null ? ` Version ${p.current}'s value can't be read now.` : ""}`,
      },
    ],
    sections: [
      {
        heading: "secret",
        lines: [
          `Version ${p.to} (${sourceLabel(p.source)}) is current again, as version ${p.version}: the flow reads it from its next run.`,
          `Version ${p.current}, current now, is kept, and can be rolled back to.`,
          "Its value is never shown.",
        ],
      },
    ],
    action: "Roll back",
  };
}

/**
 * One secret in the deploy settings: its current version and where it comes from (or why it
 * has no value), a way to set a new version (a value, an env variable, a Vault field), and its
 * history, from which an older version can be rolled back to. Setting, removing and rolling back
 * follow what the server would answer (can.tsx): refused, they are disabled, saying why.
 */
export function SecretRow({
  slug,
  name,
  info,
  unread = "",
  envNames,
  onChanged,
  readOnly = false,
}: {
  slug: string | null;
  name: string;
  info?: SecretInfo;
  /** Why the secrets couldn't be read, when they couldn't: not read is not "not set". */
  unread?: string;
  envNames: string[];
  onChanged: () => void;
  readOnly?: boolean;
}) {
  const kindOf = (source?: string): Kind => (source?.startsWith("env:") ? "env" : source?.startsWith("vault:") ? "vault" : "value");
  const [kind, setKind] = useState<Kind>(kindOf(info?.source));
  const [text, setText] = useState("");
  const [msg, setMsg] = useState("");
  // An env variable is picked from the server's names when it has some; "another name…" types one.
  const [typing, setTyping] = useState(false);
  const picking = kind === "env" && envNames.length > 0 && !typing;
  const [history, setHistory] = useState<SecretHistory | null>(null);
  const dryRun = useDryRun();
  const dialog = useDialog();
  const can = useCan(slug);
  const setting = can.may("setSecret");
  // The row follows where the secret comes from once that's known (the list loads after it).
  useEffect(() => {
    if (info) setKind(kindOf(info.source));
  }, [info?.source]);
  const fail = (e: unknown) => setMsg(e instanceof Error ? e.message : String(e));
  const loadHistory = () => slug && getSecretHistory(slug, name).then(setHistory).catch(fail);
  const changed = (what: string) => {
    setMsg(what);
    onChanged();
    if (history) loadHistory();
  };
  const save = () => {
    const typed = text.trim();
    if (!slug || !typed) return;
    const set = kind === "value" ? { value: text } : { from: `${kind}:${typed}` };
    setSecret(slug, name, set)
      .then((v) => {
        setText("");
        changed(`version ${v} set`);
      })
      .catch(fail);
  };
  // Every version goes, none left to roll back to: asked first (R43).
  const remove = async () => {
    if (!slug) return;
    const asked = `Remove ${slug}'s secret "${name}"? Every version of it is forgotten: none can be rolled back to. From its next run it reads the server's "${name}" if the server has one, and nothing otherwise.`;
    if (!(await dialog.confirm(asked, "Remove"))) return;
    deleteSecret(slug, name)
      .then(() => changed("removed"))
      .catch(fail);
  };
  // A dry run first, its result shown; rolled back once approved.
  const rollback = async (to: number) => {
    if (!slug) return;
    try {
      if (!(await dryRun.ask(secretRollbackReport(slug, name, await previewSecretRollback(slug, name, to))))) return;
      const v = await rollbackSecret(slug, name, to);
      changed(`version ${to} is current again, as version ${v}`);
    } catch (e) {
      fail(e);
    }
  };
  const k = KINDS.find((x) => x.kind === kind)!;
  const status = info ? (info.problem ? "var(--bad)" : "var(--ok)") : "var(--bad)";
  // The server's, read for want of its own: setting one here overrides it.
  const theirs = info?.server ? info : undefined;
  const mayGo = (to?: string[]) => (to ? (to.length ? `may go only to ${to.map((d) => (d.startsWith("db:") ? `the database "${d.slice(3)}"` : `https://${d}`)).join(", ")}` : "may go nowhere") : "");
  return (
    <>
      <span style={{ display: "flex", flexDirection: "column", gap: 1 }}>
        <span>{name}</span>
        <span
          style={{ color: status, fontSize: 10 }}
          title={info?.problem ?? (theirs ? `the server's, set ${when(theirs.set_at)}${theirs.to ? `; it ${mayGo(theirs.to)}` : ""}; set one here to use this deployment's own` : info ? `set ${when(info.set_at)}` : unread ? `couldn't read the secrets: ${unread}` : undefined)}
        >
          {theirs ? `the server's${theirs.to ? ` · ${mayGo(theirs.to)}` : ""}${theirs.problem ? " · can't be read" : ""}` : info ? `v${info.version} · ${sourceLabel(info.source)}${info.problem ? " · can't be read" : ""}` : unread ? "couldn't be read" : "not set"}
        </span>
      </span>
      {!readOnly && <span style={{ display: "inline-flex", gap: 4 }}>
        <select
          value={kind}
          onChange={(e) => {
            const next = e.target.value as Kind;
            setKind(next);
            // An env variable's name is suggested from the secret's; a value is never carried over.
            const suggested = KINDS[1].placeholder(name, false);
            setText(next !== "env" ? "" : envNames.length === 0 || envNames.includes(suggested) ? suggested : "");
            setTyping(false);
          }}
          disabled={!slug || setting !== true}
          title={setting === true ? k.title : setting}
          style={{ ...base, padding: "3px 4px" }}
        >
          {KINDS.map((x) => (
            <option key={x.kind} value={x.kind}>
              {x.label}
            </option>
          ))}
        </select>
        {picking ? (
          <select
            value={text}
            disabled={!slug || setting !== true}
            onChange={(e) => (e.target.value === OTHER ? (setTyping(true), setText("")) : setText(e.target.value))}
            title="a HOLON_SECRET_… variable of the server's environment or its --dotenv file"
            style={{ ...base, padding: "3px 4px", width: 158 }}
          >
            <option value="" disabled>
              choose a variable…
            </option>
            {envNames.map((n) => (
              <option key={n} value={n}>
                {n}
              </option>
            ))}
            <option value={OTHER}>another name…</option>
          </select>
        ) : (
        <input
          type={kind === "value" ? "password" : "text"}
          // Not a sign-in: a browser's saved login would fill this, and its name the field before.
          autoComplete={kind === "value" ? "new-password" : "off"}
          data-1p-ignore
          data-lpignore="true"
          value={text}
          placeholder={k.placeholder(name, !!info)}
          disabled={!slug || setting !== true}
          onChange={(e) => setText(e.target.value)}
          onKeyDown={(e) => e.key === "Enter" && save()}
          title={setting === true ? k.title : setting}
          style={{ ...input, width: 150 }}
        />
        )}
        <button style={base} onClick={save} {...can.gate("setSecret", { disabled: !slug || !text.trim() })}>
          set
        </button>
        {info && !theirs && (
          <button style={base} onClick={() => (history ? setHistory(null) : loadHistory())} title="versions and changes; roll back to an older version">
            {history ? "▾" : "▸"}
          </button>
        )}
        {info && !theirs && (
          <button style={base} onClick={remove} {...can.gate("removeSecret", { title: "remove this secret, every version" })}>
            ×
          </button>
        )}
      </span>}
      {dryRun.modal}
      {msg && <span style={{ gridColumn: "1 / -1", color: "var(--muted)", whiteSpace: "normal", maxWidth: 420 }}>{msg}</span>}
      {history && (
        <span style={{ gridColumn: "1 / -1", display: "grid", gap: 3, padding: "4px 8px", borderLeft: "2px solid var(--border)", marginLeft: 4 }}>
          {history.versions.map((v) => (
            <span key={v.version} style={{ display: "flex", gap: 8, alignItems: "center" }}>
              <span style={{ color: v.current ? "var(--ok)" : "var(--muted)", minWidth: 24 }}>v{v.version}</span>
              <span style={{ flex: 1 }}>{sourceLabel(v.source)}</span>
              <span style={{ color: "var(--faint)" }}>{when(v.set_at)}</span>
              {v.current ? (
                <span style={{ color: "var(--ok)", width: 58, textAlign: "right" }}>current</span>
              ) : (
                <button style={{ ...base, width: 58 }} onClick={() => rollback(v.version)} {...can.gate("rollBackSecret", { title: `make version ${v.version} current again` })}>
                  roll back
                </button>
              )}
            </span>
          ))}
          {history.events.length > 0 && <span style={{ color: "var(--ink)", marginTop: 4 }}>changes</span>}
          {history.events
            .slice()
            .reverse()
            .map((e, i) => (
              <span key={i} style={{ color: "var(--faint)", whiteSpace: "normal", maxWidth: 420 }}>
                {when(e.at)} · {e.action}
                {e.version ? ` v${e.version}` : ""}
                {e.source ? ` · ${sourceLabel(e.source)}` : ""}
                {e.detail ? ` · ${e.detail}` : ""}
                {e.by ? ` · by ${e.by}` : ""}
              </span>
            ))}
          {historyUnreadableSaid(history.unreadable) && <span style={{ color: "var(--faint)", whiteSpace: "normal", maxWidth: 420 }}>{historyUnreadableSaid(history.unreadable)}</span>}
        </span>
      )}
    </>
  );
}

/**
 * Which of the flow's permissions it can run without (permissions.rs: `optional`). A required
 * one not granted pauses the flow; an optional one leaves it running with those calls refused,
 * so the flow should cope with the node staying empty. Its trigger is always required. One
 * marked optional that the flow no longer uses is shown so it can be cleared (deploy refuses it).
 */
function OptionalPermissions({
  capabilities,
  requirements,
  setRequirements,
  clocked,
  fileFolders,
  readOnly = false,
}: {
  capabilities: string[];
  requirements: Requirements;
  setRequirements: (r: Requirements) => void;
  /** It has clocks (`every` nodes): the clock starts them, so it is never optional. */
  clocked: boolean;
  /** The folders its file handlers watch: a file there starts them, so that is never optional. */
  fileFolders: string[];
  readOnly?: boolean;
}) {
  const optional = requirements.optional ?? [];
  const trigger = manifestTrigger(capabilities);
  // An action is what starts its own runs: never optional either.
  const starts = (c: string) => c === trigger || (clocked && c === "Clock") || fileFolders.some((f) => c === `FileArrival(${JSON.stringify(f)})`) || c.startsWith("MailArrival(") || c.startsWith("Action(");
  const listed = [...new Set([...capabilities.filter((c) => !starts(c)), ...optional])].sort();
  if (listed.length === 0) return null;
  const toggle = (item: string, on: boolean) => {
    const next = on ? [...optional, item] : optional.filter((x) => x !== item);
    setRequirements({ ...requirements, optional: next.length > 0 ? next.sort() : undefined });
  };
  return (
    <>
      <span
        style={{ gridColumn: "1 / -1", color: "var(--ink)", marginTop: 4 }}
        title="a required permission not granted pauses the flow; an optional one leaves it running, those calls refused"
      >
        permissions: optional ones it can run without
      </span>
      {listed.map((item) => {
        const unused = !capabilities.includes(item);
        return (
          <label key={item} style={{ display: "contents" }} title={item}>
            <span style={{ color: unused ? "var(--bad)" : undefined }}>
              <Said item={item} />
              {unused ? " (no longer used)" : ""}
            </span>
            <span style={{ display: "inline-flex", gap: 6, alignItems: "center" }}>
              <input type="checkbox" checked={optional.includes(item)} onChange={(e) => toggle(item, e.target.checked)} disabled={readOnly} />
              <span style={{ color: optional.includes(item) ? "var(--faint)" : "var(--warn)" }}>{optional.includes(item) ? "optional" : "required"}</span>
            </span>
          </label>
        );
      })}
    </>
  );
}

/** The names of a flow's actions, from its capabilities (`Action("reset")` is `reset`). */
export function actionNames(capabilities: string[]): string[] {
  return capabilities.flatMap((c) => {
    const m = /^Action\((".*")\)$/.exec(c);
    return m ? [JSON.parse(m[1]) as string] : [];
  });
}

/**
 * Which of the flow's actions agents may run (permissions.rs: `agents`). Each one ticked is asked
 * for as `AgentRuns("reset")`, which a person approves; unticked, an agent is refused it. One
 * ticked that the flow no longer has is shown so it can be cleared (deploy refuses it).
 */
function AgentsMayRun({ capabilities, requirements, setRequirements, readOnly = false }: { capabilities: string[]; requirements: Requirements; setRequirements: (r: Requirements) => void; readOnly?: boolean }) {
  const agents = requirements.agents ?? [];
  const actions = actionNames(capabilities);
  const listed = [...new Set([...actions, ...agents])].sort();
  if (listed.length === 0) return null;
  const toggle = (name: string, on: boolean) => {
    const next = on ? [...agents, name] : agents.filter((x) => x !== name);
    setRequirements({ ...requirements, agents: next.length > 0 ? next.sort() : undefined });
  };
  return (
    <>
      <span
        style={{ gridColumn: "1 / -1", color: "var(--ink)", marginTop: 4 }}
        title="a person runs any action; an agent only those ticked here, once a person approves it"
      >
        agents may run
      </span>
      {actions.length > 0 && !readOnly && (
        // Every action the flow has now, ticked or unticked at once, as if each box were: an action
        // a later version adds stays unticked (settingscmd.rs `AgentsAll`, the same rule).
        <span style={{ gridColumn: "1 / -1", display: "flex", gap: 6 }}>
          <button type="button" style={base} aria-label="tick all its actions" onClick={() => setRequirements({ ...requirements, agents: [...actions].sort() })}>
            tick all
          </button>
          <button type="button" style={base} aria-label="untick all its actions" onClick={() => setRequirements({ ...requirements, agents: undefined })}>
            untick all
          </button>
        </span>
      )}
      {listed.map((name) => {
        const unused = !actions.includes(name);
        return (
          <label key={name} style={{ display: "contents" }} title={`AgentRuns(${JSON.stringify(name)})`}>
            <span style={{ color: unused ? "var(--bad)" : undefined }}>
              action {name}
              {unused ? " (no longer in the flow)" : ""}
            </span>
            <input type="checkbox" aria-label={`agents may run ${name}`} checked={agents.includes(name)} onChange={(e) => toggle(name, e.target.checked)} disabled={readOnly} style={{ justifySelf: "start" }} />
          </label>
        );
      })}
    </>
  );
}

/**
 * Whether agents may read the flow's log lines (permissions.rs: `agent_logs`). Ticked, it is asked for
 * as `AgentReadsLogs`, which a person approves; unticked, an agent is refused them, and a person reads
 * them either way. Shown for a flow that writes lines, or one still asking, so it can be cleared.
 */
function AgentsMayReadLogs({ capabilities, requirements, setRequirements, readOnly = false }: { capabilities: string[]; requirements: Requirements; setRequirements: (r: Requirements) => void; readOnly?: boolean }) {
  const asked = requirements.agent_logs === true;
  const writes = capabilities.some((c) => c.startsWith("Log("));
  if (!writes && !asked) return null;
  return (
    <>
      <span style={{ gridColumn: "1 / -1", color: "var(--ink)", marginTop: 4 }} title="a person reads its lines; an agent only if this is ticked, once a person approves it">
        agents may read
      </span>
      <label style={{ display: "contents" }} title="AgentReadsLogs">
        <span style={{ color: writes ? undefined : "var(--bad)" }}>its log lines{writes ? "" : " (it writes none now)"}</span>
        <input
          type="checkbox"
          aria-label="agents may read its logs"
          checked={asked}
          onChange={(e) => setRequirements({ ...requirements, agent_logs: e.target.checked ? true : undefined })}
          disabled={readOnly}
          style={{ justifySelf: "start" }}
        />
      </label>
    </>
  );
}

/**
 * The keys whose values the flow keeps out of its records (`taint`), as a list across the panel:
 * the ones every flow does, fixed, then its own, each removed with its ×, and a field that adds one
 * once core's rule and the list take it. Editing it rewrites the text's `flow(...)` line, as the
 * port does. With `field` `never_keep`, the keys it never keeps, the same way: none fixed, and
 * none of them in the other list.
 */
function TaintKeys({ settings, setSettings, readOnly = false, field = "taint" }: { settings: FlowSettings; setSettings: (s: FlowSettings) => void; readOnly?: boolean; field?: "taint" | "never_keep" }) {
  const [draft, setDraft] = useState("");
  const never = field === "never_keep";
  const keys = settings[field] ?? [];
  const key = draft.trim();
  const problem = key === "" ? null : never ? neverKeepKeyProblem(key, keys, settings.taint ?? []) : taintKeyProblem(key, keys, settings.never_keep ?? []);
  const set = (next: string[]) => {
    const { [field]: _, ...rest } = settings;
    setSettings(next.length > 0 ? { ...rest, [field]: next } : rest);
  };
  const add = () => {
    if (key === "" || problem) return;
    set([...keys, key]);
    setDraft("");
  };
  const chip: CSSProperties = { display: "inline-flex", alignItems: "center", gap: 2, padding: "0 4px", border: "1px solid var(--border)", borderRadius: 3 };
  return (
    <>
      <span
        style={{ gridColumn: "1 / -1", marginTop: 4 }}
        title={
          never
            ? "keys whose values the host never keeps, guarded where they stand under the key, whatever their length: a write or a send that holds one is refused (a request to a host is sent). Its records show ‹never_keep:key› in their place. A flow with one can't wait yet"
            : "keys whose values the host never keeps of any run: a header, a query or path parameter, a body field, a message. Its records show ‹taint:key› in their place"
        }
      >
        {never ? "never keeps" : "keeps out of its records"}
      </span>
      <div style={{ gridColumn: "1 / -1", display: "flex", flexDirection: "column", gap: 4, minWidth: 0 }} aria-label={never ? "never_keep keys" : "taint keys"}>
        <div style={{ display: "flex", flexWrap: "wrap", gap: 4 }}>
          {!never && alwaysTainted().map((k) => (
            <span key={k} style={{ ...chip, color: "var(--faint)", borderStyle: "dashed" }} title="every flow keeps it out">
              {k}
            </span>
          ))}
          {keys.map((k) => (
            <span key={k} style={{ ...chip, color: "var(--ink)" }}>
              {k}
              {!readOnly && (
                <button
                  onClick={() => set(keys.filter((x) => x !== k))}
                  aria-label={never ? `stop never keeping ${k}` : `stop keeping ${k} out`}
                  title={never ? `keep the values of ${k} again` : `record the values of ${k} again`}
                  style={{ border: "none", background: "none", color: "var(--faint)", cursor: "pointer", padding: 0, fontSize: 11, lineHeight: 1 }}
                >
                  ×
                </button>
              )}
            </span>
          ))}
        </div>
        {!readOnly && (
          <input
            value={draft}
            placeholder={never ? "add a key (cvc), Enter" : "add a key (x-api-key), Enter"}
            aria-label={never ? "add a key it never keeps" : "add a taint key"}
            autoComplete="off"
            onChange={(e) => setDraft(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") add();
            }}
            style={{ ...input, width: "100%", ...(problem ? { borderColor: "var(--bad)" } : {}) }}
          />
        )}
        {problem && <span style={{ color: "var(--bad)" }}>{problem}</span>}
      </div>
    </>
  );
}

function GroupHead({ label, open, onToggle, first = false }: {
  label: string; open: boolean; onToggle: () => void; first?: boolean;
}) {
  return (
    <button
      style={{
        gridColumn: "1 / -1",
        display: "flex",
        alignItems: "center",
        width: "100%",
        font: "inherit",
        background: "transparent",
        border: "none",
        borderTop: first ? "none" : "1px solid var(--border)",
        color: "var(--faint)",
        cursor: "pointer",
        textAlign: "left",
        padding: first ? "0 0 5px" : "8px 0 5px",
        fontSize: 10,
        letterSpacing: "0.12em",
        textTransform: "uppercase",
      }}
      onClick={onToggle}
    >
      {label}
      <span style={{ fontSize: 9, opacity: 0.5, marginLeft: "auto" }}>{open ? "▾" : "▸"}</span>
    </button>
  );
}

/** What a flow's code says it needs (core's `hosts_needs`, through the bridge): plain HTTP to
 *  each host its imports write `http://`, and private addresses for one written as one. */
export type CodeNeeds = { plain_http: string[]; private_addresses: boolean };
export const NO_NEEDS: CodeNeeds = { plain_http: [], private_addresses: false };

/**
 * The deploy settings: server, limits, network, permissions and secrets, each a group that folds.
 * `open`: whether they are shown (what the host allows and the secrets are read once they are).
 * `deployment`: the flow's, when it has one: its settings are shown, and changed, as it has them;
 * without one, `ask` (null: as the text says) is what its first deploy sends.
 */
export function DeploySettings({
  open,
  settings,
  setSettings,
  ask,
  setAsk,
  deployment,
  onApplied,
  needs = NO_NEEDS,
  slug,
  secretNames,
  capabilities,
  clocks = [],
  fileFolders = [],
  readOnly = false,
}: {
  open: boolean;
  settings: FlowSettings;
  setSettings: (s: FlowSettings) => void;
  /** The deployment's settings as changed here, not yet on it (tabs.ts `FlowMeta.ask`). */
  ask: DeploymentSettings | null;
  setAsk: (a: DeploymentSettings | null) => void;
  deployment?: DeploymentEntry;
  /** Its settings were changed on its deployment here: the deployments should be read again. */
  onApplied?: () => void;
  needs?: CodeNeeds;
  slug: string | null;
  secretNames: string[];
  capabilities: string[];
  clocks?: string[];
  fileFolders?: string[];
  readOnly?: boolean;
}) {
  const [policy, setPolicy] = useState<HostPolicy | null>(null);
  const [secrets, setSecrets] = useState<SecretInfo[]>([]);
  const [secretsUnread, setSecretsUnread] = useState("");
  const [envNames, setEnvNames] = useState<string[]>([]);
  const reloadSecrets = () => {
    if (slug)
      listSecrets(slug).then(
        (s) => {
          setSecrets(s);
          setSecretsUnread("");
        },
        (e: unknown) => setSecretsUnread(whyUnread(e)),
      );
  };
  useEffect(() => {
    if (open && !policy) getPermissions().then(setPolicy).catch(() => {});
  }, [open, policy]);
  useEffect(reloadSecrets, [open, slug]);
  useEffect(() => {
    if (open) getEnvSecretNames().then((r) => setEnvNames(r.names)).catch(() => setEnvNames([]));
  }, [open]);

  const [openGroups, setOpenGroups] = useState<Set<string>>(
    () => new Set(["server", "limits", "network", "permissions", "secrets"])
  );
  const toggleGroup = (key: string) =>
    setOpenGroups((prev) => {
      const next = new Set(prev);
      if (next.has(key)) next.delete(key); else next.add(key);
      return next;
    });
  const [hideDefaults, setHideDefaults] = useState(false);

  // The deployment's settings: as it has them, or (none yet) as the text says, a first deploy's;
  // and as changed here, which the next deploy carries.
  const said = textSettings(settings);
  const theirs = deployment ? deploymentSettings(deployment) : null;
  const from = theirs ?? said;
  const values = ask ?? from;
  const changed = ask !== null && settingsKey(ask) !== settingsKey(from);
  const setValues = (v: DeploymentSettings) => setAsk(settingsKey(v) === settingsKey(from) ? null : v);
  const req: Requirements = values.requirements ?? {};
  const setReq = (r: Requirements) => setValues({ ...values, requirements: r });
  // The pages typed as typed (a comma mid-list stays), read as the list it makes.
  const [pagesTyped, setPagesTyped] = useState<string | null>(null);
  // The port typed as typed, taken once it is one (1 to 65535).
  const [portTyped, setPortTyped] = useState<string | null>(null);
  const can = useCan(slug);
  const dialog = useDialog();
  const [applyMsg, setApplyMsg] = useState<{ text: string; bad: boolean } | null>(null);
  const apply = async () => {
    if (!slug || !deployment || !theirs || !ask) return;
    setApplyMsg(null);
    try {
      const outcome = await applySettings(slug, deployment.unit, theirs, ask, dialog, actionsOf(deployment));
      if (!outcome) return;
      setAsk(null);
      setApplyMsg({ text: outcome, bad: false });
      onApplied?.();
    } catch (e) {
      setApplyMsg({ text: e instanceof Error ? e.message : String(e), bad: true });
    }
  };
  const noPlainHttp = policy !== null && !policy.allow_plain_http;
  const noPrivate = policy !== null && !policy.allow_private_addresses;
  const hasPlainHttp = needs.plain_http.length > 0;
  // What the flow says of each limit (its deployment block): the deployed version's, else the
  // text's, for a flow not deployed yet. Below a floor is refused on every path, and where the
  // deployment differs from it is said as the server says it (floors.rs).
  const block = deployment ? deployment.flow_deployment : settings.deployment;

  return (
    <div className="hl-settings">
      <label className="hl-settings__defaults" title="hide settings that are still at their defaults">
        <input type="checkbox" checked={hideDefaults} onChange={(e) => setHideDefaults(e.target.checked)} />
        hide defaults
      </label>
      <div role="note" aria-label="whose settings" style={{ fontSize: 11, color: "var(--muted)", margin: "0 0 6px", maxWidth: 560, whiteSpace: "normal" }}>
        {deployment
          ? `Its limits, the pages it answers and what agents may do are its deployment's: a deploy keeps them.${changed ? " Changed here, not on it yet: the next deploy carries the change, or apply it now." : ""}`
          : "Its first deploy is set up with these, starting from what its text says; then they are its deployment's."}
        {changed && deployment && !readOnly && (
          <span style={{ display: "inline-flex", gap: 6, marginLeft: 8 }}>
            <button style={base} onClick={apply} {...can.gate("settings", { title: "change them on the deployment now, under the version it runs" })}>
              apply now…
            </button>
            <button style={base} onClick={() => setAsk(null)} title="back to the deployment's own">
              undo
            </button>
          </span>
        )}
        {changed && !deployment && !readOnly && (
          <button style={{ ...base, marginLeft: 8 }} onClick={() => setAsk(null)} title="back to what the text says">
            as the text says
          </button>
        )}
        {applyMsg && (
          <div style={{ color: applyMsg.bad ? "var(--bad)" : "var(--muted)" }} role="status">
            {applyMsg.text}
          </div>
        )}
      </div>
      <div
        style={{
          display: "grid",
          gridTemplateColumns: "minmax(0, 180px) minmax(0, 360px)",
          gap: "4px 8px",
          alignItems: "start",
          alignContent: "start",
          fontSize: 11,
          color: "var(--muted)",
        }}
      >
        <GroupHead label="server" open={openGroups.has("server")} onToggle={() => toggleGroup("server")} first />
        {openGroups.has("server") && (
          <>
            {deployment ? (
              <>
                <span title="the port its routes answer on: the deployment's, kept by every deploy">port</span>
                <input
                  value={portTyped ?? (values.port === undefined ? "" : String(values.port))}
                  placeholder="none: it has no routes"
                  onChange={(e) => {
                    setPortTyped(e.target.value);
                    const n = Number(e.target.value);
                    if (Number.isInteger(n) && n >= 1 && n <= 65535) setValues({ ...values, port: n });
                  }}
                  onBlur={() => setPortTyped(null)}
                  disabled={readOnly}
                  style={{ ...input, width: "100%" }}
                />
              </>
            ) : (
              <>
                <span title="the port a flow with routes (request nodes) answers on: its first deploy's, then its deployment's">port</span>
                <input value={settings.port} onChange={(e) => setSettings({ ...settings, port: e.target.value })} disabled={readOnly} style={{ ...input, width: "100%" }} />
              </>
            )}
            {(!hideDefaults || (values.browsers ?? []).length > 0) && (
              <>
                <span title="web pages on other sites that may call its routes (CORS): * for any, or origins like https://example.com; the deployment's">web pages from</span>
                <input
                  value={pagesTyped ?? (values.browsers ?? []).join(", ")}
                  placeholder="none (* or https://site)"
                  onChange={(e) => {
                    setPagesTyped(e.target.value);
                    setValues({ ...values, browsers: browsersOf({ browsers: e.target.value }) });
                  }}
                  onBlur={() => setPagesTyped(null)}
                  disabled={readOnly}
                  style={{ ...input, width: "100%" }}
                />
              </>
            )}
            {(!hideDefaults || !!settings.taint?.length) && <TaintKeys settings={settings} setSettings={setSettings} readOnly={readOnly} />}
            {(!hideDefaults || !!settings.never_keep?.length) && <TaintKeys settings={settings} setSettings={setSettings} readOnly={readOnly} field="never_keep" />}
            {clocks.length > 0 && (
              <>
                <span title="its every nodes: each runs its group on its own period">clocks</span>
                <span style={{ color: "var(--ink)" }}>{clocks.join(", ")}</span>
              </>
            )}
          </>
        )}
        <GroupHead label="limits" open={openGroups.has("limits")} onToggle={() => toggleGroup("limits")} />
        {openGroups.has("limits") && (
          <>
            {LIMITS.filter(([name]) => !hideDefaults || req.limits?.[name] !== undefined || flowSays(block, name) !== null).map(([name]) => {
              const flow = flowSays(block, name);
              const label = fieldOf(name);
              return (
                <label key={name} style={{ display: "contents" }}>
                  <span>{label}</span>
                  <input
                    value={req.limits?.[name] ?? ""}
                    placeholder={policy ? String(policy.defaults[name]) : ""}
                    title={policy ? `default ${policy.defaults[name]}, ceiling ${policy.ceilings[name]}` : undefined}
                    onChange={(e) => setReq(withLimit(req, name, e.target.value))}
                    disabled={readOnly}
                    style={{ ...input, width: "100%" }}
                  />
                  {flow && (
                    <span aria-label={`what the flow says of ${name}`} style={{ gridColumn: "2", fontSize: 11, color: "var(--muted)", whiteSpace: "normal" }}>
                      the flow: {flow.says}
                    </span>
                  )}
                </label>
              );
            })}
            {hideDefaults && !Object.keys(req.limits ?? {}).length && (
              <span style={{ gridColumn: "1 / -1", color: "var(--faintest)", fontStyle: "italic" }}>none set</span>
            )}
            {/* Where the deployment differs from what its flow says, as the server wrote it (floors.rs). */}
            {differencesSaid(deployment).map((l) => (
              <span key={l} role="note" aria-label="where it differs from what its flow says" style={{ gridColumn: "1 / -1", fontSize: 11, color: "var(--muted)", whiteSpace: "normal" }}>
                {l}
              </span>
            ))}
          </>
        )}
        <GroupHead label="network" open={openGroups.has("network")} onToggle={() => toggleGroup("network")} />
        {openGroups.has("network") && (
          <>
            {(!hideDefaults || hasPlainHttp) && (
              <>
                <span title="hosts its imports write http://, called over plain HTTP; this host must allow plain HTTP at all">plain HTTP to</span>
                <span style={{ color: hasPlainHttp ? (noPlainHttp ? "var(--bad)" : "var(--ink)") : "var(--faint)" }} aria-label="plain HTTP to">
                  {hasPlainHttp ? needs.plain_http.join(", ") : "none: HTTPS only"}
                  {hasPlainHttp && noPlainHttp ? " · this host never grants it" : ""}
                </span>
              </>
            )}
            {(!hideDefaults || needs.private_addresses) && (
              <>
                <span title="this machine and its network: loopback, private and link-local addresses">private addresses</span>
                <span style={{ color: needs.private_addresses ? (noPrivate ? "var(--bad)" : "var(--ink)") : "var(--faint)" }} aria-label="private addresses">
                  {needs.private_addresses ? "yes: it calls one by address" : "no"}
                  {needs.private_addresses && noPrivate ? " · this host never grants them" : ""}
                </span>
              </>
            )}
            {!hideDefaults && (
              <span style={{ gridColumn: "1 / -1", color: "var(--faintest)", whiteSpace: "normal", maxWidth: 540 }}>
                From its code: an import written host:http://… is called over plain HTTP, and one written as localhost or a private address reaches private addresses.
              </span>
            )}
            {hideDefaults && !hasPlainHttp && !needs.private_addresses && (
              <span style={{ gridColumn: "1 / -1", color: "var(--faintest)", fontStyle: "italic" }}>none set</span>
            )}
          </>
        )}
        <GroupHead label="permissions" open={openGroups.has("permissions")} onToggle={() => toggleGroup("permissions")} />
        {openGroups.has("permissions") && (
          <>
            <OptionalPermissions capabilities={capabilities} requirements={req} setRequirements={setReq} clocked={clocks.length > 0} fileFolders={fileFolders} readOnly={readOnly} />
            <AgentsMayRun capabilities={capabilities} requirements={req} setRequirements={setReq} readOnly={readOnly} />
            <AgentsMayReadLogs capabilities={capabilities} requirements={req} setRequirements={setReq} readOnly={readOnly} />
            {capabilities.length === 0 && !req.optional?.length && !req.agents?.length && !req.agent_logs && (
              <span style={{ gridColumn: "1 / -1", color: "var(--faintest)", fontStyle: "italic" }}>none</span>
            )}
          </>
        )}
        {secretNames.length > 0 && (
          <>
            <GroupHead label="secrets" open={openGroups.has("secrets")} onToggle={() => toggleGroup("secrets")} />
            {openGroups.has("secrets") && (
              <>
                {!slug && (
                  <span style={{ gridColumn: "1 / -1", color: "var(--faint)", fontStyle: "italic" }}>name the flow first</span>
                )}
                {secretNames.map((name) => (
                  <SecretRow key={name} slug={slug} name={name} info={secrets.find((x) => x.name === name)} unread={secretsUnread} envNames={envNames} onChanged={reloadSecrets} readOnly={readOnly} />
                ))}
              </>
            )}
          </>
        )}
      </div>
    </div>
  );
}
