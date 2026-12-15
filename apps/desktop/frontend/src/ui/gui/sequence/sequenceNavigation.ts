import type { SequenceLane } from "../../../types";

/** Indices address the current view. Only paths of fixture IDs survive a layout reorder. */
export type LaneBranch = {
  lane: SequenceLane;
  parents: number[];
  path: number[];
  breadcrumb: string;
};

export function laneBranches(lanes: SequenceLane[]): LaneBranch[] {
  const stack: { index: number; lane: SequenceLane }[] = [];
  return lanes.map((lane, index) => {
    stack.length = lane.depth;
    const parents = stack.map((entry) => entry.index);
    const breadcrumb = stack.map((entry) => entry.lane.label).join(" › ");
    stack.push({ index, lane });
    return {
      lane, parents, breadcrumb,
      path: stack.map((entry) => entry.lane.target.fixture)
    };
  });
}

export function collapsedGroupIndices(branches: LaneBranch[], paths: number[][]) {
  const keys = new Set(paths.map((path) => path.join("/")));
  return new Set(branches.flatMap(({ lane, path }, index) => lane.kind === "group" && keys.has(path.join("/")) ? [index] : []));
}

/** Reveal a lane without changing the folding of the destination itself or any sibling. */
export function revealLane(branch: LaneBranch, collapsed: ReadonlySet<number>) {
  const next = new Set(collapsed);
  for (const parent of branch.parents) next.delete(parent);
  return next;
}

/** Rank direct name matches first. Additional words can disambiguate a parent group. */
export function laneMatch(label: string, breadcrumb: string, query: string): number {
  const normalize = (text: string) => text.toLowerCase().trim().replace(/[_\s-]+/g, " ");
  const name = normalize(label);
  const search = normalize(query);
  if (search === "" || name === search) return 1;
  if (name.startsWith(search)) return 0.9;
  if (name.includes(search)) return 0.8;
  const words = search.split(" ");
  const parent = normalize(breadcrumb);
  return words.some((word) => name.includes(word)) &&
    words.every((word) => name.includes(word) || parent.includes(word)) ? 0.5 : 0;
}
