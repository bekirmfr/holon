// What a flow document places from saved flows: each node placed from one, with which save. A save
// and a deploy send it beside the text (`uses`), and the server keeps it in its listings.
//
// A saved flow isn't placed as a node for now (Palette.tsx SAVED_NOT_PLACED): a flow is kept as its
// text, and a placed node read back from text carries no `source`, so this finds nothing in a flow
// opened from the server. Who places what, the update a placed node offered and the ask before a
// save changed ports others placed went with the feature (git has them for its design).

/** One saved flow placed as a node: its name, and which save of it. */
export type Placed = { flow: string; saved_at: number };

type Sourced = { data?: { source?: { flow?: unknown; savedAt?: unknown } } };

/** What a flow document places: each node placed from a saved flow, with which save. */
export function usesIn(doc: { nodes: unknown[] }): Placed[] {
  return (doc.nodes as Sourced[]).flatMap((n) => {
    const s = n.data?.source;
    return s && typeof s.flow === "string" && typeof s.savedAt === "number" ? [{ flow: s.flow, saved_at: s.savedAt }] : [];
  });
}
