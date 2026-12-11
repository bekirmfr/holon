// The pages shown over the canvas: which shows each place the address names, and the server's
// activity (home's pane). The pages themselves are files of their own (FlowsPage, LibraryPage…).

import { useEffect, useState } from "react";
import { getActivity, whyUnread, type ActivityEntry } from "./server";
import { Unread } from "./ui/Unread";
import { shortIds } from "./shortIds";
import { flowAddressable, type Route } from "./routes";

/** Which top-level view is showing. The canvas is never unmounted (React Flow's own state —
 *  nodes mid-edit, viewport — lives there and must survive navigation); the other pages render
 *  as overlays on top of it. `marketplace` is deliberately absent: deferred, and a menu entry
 *  that can't be picked shouldn't be representable as a page state either. */
export type AppPage = "canvas" | "editor-home" | "approvals" | "flows" | "library" | "flow" | "resources" | "people" | "policy" | "home" | "welcome" | "docs";

/** The page that shows the place `r` names (routes.ts). A place the editor has no page of its
 *  own for yet is shown by the page that has what it names: the host's pages are admin's. */
export function pageOf(r: Route): AppPage {
  switch (r.kind) {
    case "editor":
    case "editor-home":
      // The editor's Home tab is over the canvas, as a page is: which shows is the editor's say.
      return "canvas";
    case "approvals":
    case "review":
      return "approvals";
    case "flows":
      return "flows";
    case "library":
      return "library";
    case "flow":
    case "run":
      return "flow";
    case "docs":
      return "docs";
    case "start":
      return "welcome";
    case "resources":
    case "people":
    case "policy":
      return r.kind;
    case "principal":
    case "group":
    case "access-version":
      return "people";
    default:
      return "home";
  }
}

/** The place page `p` is at, when it is asked for by itself. */
export function routeOfPage(p: AppPage): Route {
  switch (p) {
    case "canvas":
      return { kind: "editor", slug: null, view: false, seq: null };
    case "editor-home":
      return { kind: "editor-home" };
    case "home":
      return { kind: "overview" };
    case "welcome":
      return { kind: "start" };
    case "docs":
      return { kind: "docs", page: null, anchor: null };
    case "resources":
      return { kind: "resources", tab: "databases" };
    case "people":
      return { kind: "people", tab: "people" };
    case "policy":
      return { kind: "policy" };
    case "flow":
      return { kind: "flows" };
    case "library":
      return { kind: "library", tab: "samples" };
    case "approvals":
      return { kind: "approvals", tab: "deploys" };
    default:
      return { kind: p };
  }
}

/** Where the address should say the editor is, when it names a place shown by another's page:
 *  that page's own place (a run is viewed in the editor). Null when `r` is shown as it is. */
export function shownAt(r: Route): Route | null {
  switch (r.kind) {
    case "flow":
    case "run":
      return flowAddressable(r.slug) ? null : { kind: "flows" };
    case "signin":
    case "notfound":
      return routeOfPage(pageOf(r));
    default:
      return null;
  }
}

/** What an activity line that can't be read says, at its place, by why. A why the editor doesn't
 *  know yet (a newer server's) says only that it can't be read: an entry of any shape is drawn,
 *  never thrown on, since a throw here takes the whole page it is on down (the Overview, every host
 *  page). */
export const UNREADABLE_SAID: Record<string, string> = {
  key_missing: "(this line can't be read: it was written under a key this key file doesn't have)",
  changed: "(this line can't be read: it was changed, or wasn't written by this server)",
};
export const UNREADABLE_FALLBACK = "(this line can't be read)";
const unreadableSaid = (why: string) => (Object.hasOwn(UNREADABLE_SAID, why) ? UNREADABLE_SAID[why] : UNREADABLE_FALLBACK);

/** How a row of the activity list looks, read or not. */
const row = { color: "var(--muted)", fontSize: "var(--fs-sm)", padding: "3px 0", overflowWrap: "anywhere" } as const;

/** What was done on the server, newest first, and by whom (activity.rs): read again whenever the
 *  deployments change (`version`). A line that can't be read is said at its place, muted as a row
 *  is, with no time. */
/** `bare`: without its own heading (inside a home pane, which has one). */
export function ActivityList({ version, bare = false }: { version: string; bare?: boolean }) {
  const [entries, setEntries] = useState<ActivityEntry[] | null>(null);
  const [unread, setUnread] = useState("");
  useEffect(() => {
    getActivity().then(
      (e) => {
        setEntries(e);
        setUnread("");
      },
      (e: unknown) => setUnread(whyUnread(e)),
    );
  }, [version]);
  if (unread && !entries) return <Unread what="what was done on the server" why={unread} />;
  if (!entries || entries.length === 0) return bare ? <span style={{ color: "var(--faint)", fontSize: 11 }}>nothing yet</span> : null;
  return (
    <div style={{ marginTop: bare ? 0 : 20 }}>
      {!bare && <h2 className="hl-host-page__head">Activity</h2>}
      {entries.map((e, i) =>
        "unreadable" in e ? (
          <div key={i} style={row}>
            {unreadableSaid(String(e.unreadable))}
          </div>
        ) : (
          // A long id (a run's hash) is said by its first eight, whole in the title; anything else
          // too long for the column wraps rather than widening the page.
          <div key={i} style={row}>
            <span style={{ color: "var(--faint)" }}>{new Date(e.at * 1000).toLocaleString()}</span> · {e.action}{" "}
            <span style={{ color: "var(--accent)" }} title={shortIds(e.target) === e.target ? undefined : e.target}>
              {shortIds(e.target)}
            </span>
            {e.by && <span style={{ color: "var(--faint)" }}> · by {e.by}</span>}
            {e.note && <span style={{ color: "var(--body)" }}>: “{e.note}”</span>}
          </div>
        ),
      )}
    </div>
  );
}
