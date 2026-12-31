import type {
  GuiChannelPlace,
  GuiObjectRef,
  GuiPixelRoute,
  PatchFixtureTarget,
  PatchGuiDocument,
  SetupController,
  SetupControllerConfig,
  SetupControllerPort
} from "../../../types";
import { guiObjectKey, sameGuiObject } from "../../../workspace/guiIdentity";
import { naturalCollator } from "../../../workspace/helpers";

/** GRB: WS2811 and WS2812 pixels read green, red, then blue. */
export const RGB_ORDER: [number, number, number] = [1, 0, 2];
export const RGBW_ORDER: [number, number, number, number] = [1, 0, 2, 3];
export const ENCODINGS = [
  { value: "rgb", label: "RGB" },
  { value: "rgbw", label: "RGBW" },
  { value: "channels", label: "Channels" }
] as const;
/** The most channels a pixel of a Channels output takes. */
export const MAX_CHANNEL_COLORS = 4;
export const WHITE = "#ffffff";
export const STARTS = [
  { value: "next", label: "After previous" },
  { value: "channel", label: "Channel" }
] as const;

const COMPONENT_LETTERS = "RGBW";
const COMPONENTS = [0, 1, 2, 3];
const distinct = (order: number[]) => new Set(order).size === order.length;

export type OrderedEncoding = Extract<GuiPixelRoute["encoding"], { order: readonly number[] }>;

export const RGB_ORDERS: OrderedEncoding[] = COMPONENTS.slice(0, 3).flatMap((a) =>
  COMPONENTS.slice(0, 3).flatMap((b) =>
    COMPONENTS.slice(0, 3)
      .filter((c) => distinct([a, b, c]))
      .map((c) => ({ type: "rgb" as const, order: [a, b, c] as [number, number, number] }))
  )
);

export const RGBW_ORDERS: OrderedEncoding[] = COMPONENTS.flatMap((a) =>
  COMPONENTS.flatMap((b) =>
    COMPONENTS.flatMap((c) =>
      COMPONENTS.filter((d) => distinct([a, b, c, d])).map((d) => ({
        type: "rgbw" as const,
        order: [a, b, c, d] as [number, number, number, number]
      }))
    )
  )
);

export const orderName = (order: readonly number[]) =>
  order.map((component) => COMPONENT_LETTERS[component]).join("");

export const encodingName = (encoding: GuiPixelRoute["encoding"]) =>
  encoding.type === "channels" ? `${encoding.colors.length} ch` : orderName(encoding.order);

export const encodingWidth = (encoding: GuiPixelRoute["encoding"]) =>
  encoding.type === "rgb" ? 3 : encoding.type === "rgbw" ? 4 : encoding.colors.length;

export const firstPort = (controller: SetupController | undefined) => controller?.ports[0]?.id ?? 0;

export const portLabel = (port: SetupControllerPort) =>
  port.donder === null ? port.name : `${port.name} (${port.donder.slotCount} ch)`;

export function placeLabels(place: GuiChannelPlace): { compact: string; full: string } {
  switch (place.type) {
    case "universes":
      if (place.firstUniverse === place.lastUniverse) {
        return place.firstChannel === place.lastChannel
          ? {
            compact: `U${place.firstUniverse}:${place.firstChannel}`,
            full: `universe ${place.firstUniverse}, channel ${place.firstChannel}`
          }
          : {
            compact: `U${place.firstUniverse}:${place.firstChannel}–${place.lastChannel}`,
            full: `universe ${place.firstUniverse}, channels ${place.firstChannel}–${place.lastChannel}`
          };
      }
      return {
        compact: `U${place.firstUniverse}:${place.firstChannel}–U${place.lastUniverse}:${place.lastChannel}`,
        full: `universe ${place.firstUniverse} channel ${place.firstChannel} to universe ${place.lastUniverse} channel ${place.lastChannel}`
      };
    case "port":
      return place.first === place.last
        ? { compact: `${place.port}:${place.first}`, full: `${place.port}, channel ${place.first}` }
        : { compact: `${place.port}:${place.first}–${place.last}`, full: `${place.port}, channels ${place.first}–${place.last}` };
  }
}

export function controllerProtocolSummary(config: SetupControllerConfig): string {
  switch (config.type) {
    case "e131": {
      const target = config.destination ?? "Multicast";
      const last = config.universes.start + config.universes.count - 1;
      const range = config.universes.count <= 1 ? `U${config.universes.start}` : `U${config.universes.start}–U${last}`;
      return `E1.31 · ${target} · ${range}`;
    }
    case "artNet": {
      const target = config.broadcast ? "Broadcast" : config.destination;
      const last = config.universes.start + config.universes.count - 1;
      const range = config.universes.count <= 1 ? `U${config.universes.start}` : `U${config.universes.start}–U${last}`;
      return `Art-Net · ${target} · ${range}`;
    }
    case "donder":
      return config.device === "" ? "Donder · Unassigned" : `Donder · ${config.device}`;
  }
}

export function routePixelCount(route: GuiPixelRoute, fixture: PatchFixtureTarget | undefined): number {
  return route.pixels !== null ? route.pixels.count : (fixture?.pixelCount ?? 0);
}

export function routeChannelCount(route: GuiPixelRoute, fixture: PatchFixtureTarget | undefined): number {
  return routePixelCount(route, fixture) * encodingWidth(route.encoding);
}

export type IndexedRoute = {
  route: GuiPixelRoute;
  fixture: PatchFixtureTarget | undefined;
  fixtureName: string;
  place: GuiChannelPlace | undefined;
  labels: { compact: string; full: string } | null;
  pixels: number;
  channels: number;
  order: string;
  hasIssue: boolean;
  /** Position within its port's route chain (0-based). */
  portIndex: number;
  /** Total routes on its port. */
  portCount: number;
};

export type PortGroup = {
  key: string;
  portId: number;
  port: SetupControllerPort | null;
  label: string;
  slotCapacity: number | null;
  totalPixels: number;
  totalChannels: number;
  routes: IndexedRoute[];
};

export type ControllerGroup = {
  key: string;
  controller: SetupController | null;
  label: string;
  subtitle: string;
  totalRoutes: number;
  totalPixels: number;
  totalChannels: number;
  hasProblems: boolean;
  ports: PortGroup[];
};

export type PatchIndex = {
  fixtureById: Map<number, PatchFixtureTarget>;
  placementByRoute: Map<number, GuiChannelPlace>;
  controllerByKey: Map<string, SetupController>;
  routeById: Map<number, GuiPixelRoute>;
  patchedFixtureIds: Set<number>;
  unpatchedFixtures: PatchFixtureTarget[];
  sortedFixtures: PatchFixtureTarget[];
  totalPixels: number;
  problemRouteCount: number;
};

export function buildPatchIndex(document: PatchGuiDocument): PatchIndex {
  const fixtureById = new Map<number, PatchFixtureTarget>();
  for (const fixture of document.fixtures) {
    fixtureById.set(fixture.id, fixture);
  }
  const placementByRoute = new Map<number, GuiChannelPlace>();
  for (const placement of document.placements) {
    placementByRoute.set(placement.route, placement.place);
  }
  const controllerByKey = new Map<string, SetupController>();
  for (const controller of document.controllers) {
    controllerByKey.set(guiObjectKey(controller.sourceRef), controller);
  }
  const routeById = new Map<number, GuiPixelRoute>();
  const patchedFixtureIds = new Set<number>();
  let totalPixels = 0;
  let problemRouteCount = 0;
  for (const route of document.routes) {
    routeById.set(route.id, route);
    patchedFixtureIds.add(route.fixture);
    const fixture = fixtureById.get(route.fixture);
    totalPixels += routePixelCount(route, fixture);
    const controller = controllerByKey.get(guiObjectKey(route.controller));
    const hasPort = controller?.ports.some((port) => port.id === route.port) === true;
    if (fixture === undefined || controller === undefined || !hasPort || !placementByRoute.has(route.id)) {
      problemRouteCount += 1;
    }
  }
  const sortedFixtures = [...document.fixtures].sort((a, b) => naturalCollator.compare(a.name, b.name));
  const unpatchedFixtures = sortedFixtures.filter(
    (fixture) => fixture.pixelCount > 0 && !patchedFixtureIds.has(fixture.id)
  );
  return {
    fixtureById,
    placementByRoute,
    controllerByKey,
    routeById,
    patchedFixtureIds,
    unpatchedFixtures,
    sortedFixtures,
    totalPixels,
    problemRouteCount
  };
}

export function buildControllerGroups(
  document: PatchGuiDocument,
  index: PatchIndex,
  query: string,
  onlyProblems: boolean
): ControllerGroup[] {
  const needle = query.trim().toLowerCase();
  const routesByController = new Map<string, GuiPixelRoute[]>();
  const orphanRoutes: GuiPixelRoute[] = [];

  for (const route of document.routes) {
    const key = guiObjectKey(route.controller);
    if (index.controllerByKey.has(key)) {
      const list = routesByController.get(key) ?? [];
      list.push(route);
      routesByController.set(key, list);
    } else {
      orphanRoutes.push(route);
    }
  }

  const makeIndexed = (route: GuiPixelRoute, portIndex: number, portCount: number, validPort: boolean): IndexedRoute => {
    const fixture = index.fixtureById.get(route.fixture);
    const place = index.placementByRoute.get(route.id);
    const labels = place === undefined ? null : placeLabels(place);
    const pixels = routePixelCount(route, fixture);
    const channels = routeChannelCount(route, fixture);
    const order = encodingName(route.encoding);
    const hasIssue = fixture === undefined || !validPort || place === undefined;
    return {
      route,
      fixture,
      fixtureName: fixture?.name ?? "Missing fixture",
      place,
      labels,
      pixels,
      channels,
      order,
      hasIssue,
      portIndex,
      portCount
    };
  };

  const matchesQuery = (
    controllerLabel: string,
    controllerSubtitle: string,
    portName: string,
    item: IndexedRoute
  ): boolean => {
    if (needle === "") return true;
    return (
      item.fixtureName.toLowerCase().includes(needle)
      || controllerLabel.toLowerCase().includes(needle)
      || controllerSubtitle.toLowerCase().includes(needle)
      || portName.toLowerCase().includes(needle)
      || item.order.toLowerCase().includes(needle)
      || (item.labels?.compact.toLowerCase().includes(needle) ?? false)
    );
  };

  const groups: ControllerGroup[] = [];

  for (const controller of document.controllers) {
    const key = guiObjectKey(controller.sourceRef);
    const subtitle = controllerProtocolSummary(controller.config);
    const controllerMatches = needle !== ""
      && (controller.label.toLowerCase().includes(needle) || subtitle.toLowerCase().includes(needle));
    const allRoutes = routesByController.get(key) ?? [];
    const routesByPort = new Map<number, GuiPixelRoute[]>();
    const unported: GuiPixelRoute[] = [];
    const portIds = new Set(controller.ports.map((port) => port.id));

    for (const route of allRoutes) {
      if (portIds.has(route.port)) {
        const list = routesByPort.get(route.port) ?? [];
        list.push(route);
        routesByPort.set(route.port, list);
      } else {
        unported.push(route);
      }
    }

    const ports: PortGroup[] = [];
    let totalRoutes = 0;
    let totalPixels = 0;
    let totalChannels = 0;
    let hasProblems = false;

    for (const port of controller.ports) {
      const portRoutes = routesByPort.get(port.id) ?? [];
      const indexed = portRoutes.map((route, i) => makeIndexed(route, i, portRoutes.length, true));
      const filtered = indexed.filter((item) => {
        if (onlyProblems && !item.hasIssue) return false;
        if (needle === "" || controllerMatches) return true;
        return matchesQuery(controller.label, subtitle, port.name, item);
      });
      if (onlyProblems && filtered.length === 0) continue;
      if (needle !== "" && !controllerMatches && filtered.length === 0) continue;

      let portPixels = 0;
      let portChannels = 0;
      for (const item of filtered) {
        portPixels += item.pixels;
        portChannels += item.channels;
        if (item.hasIssue) hasProblems = true;
      }
      totalRoutes += filtered.length;
      totalPixels += portPixels;
      totalChannels += portChannels;
      ports.push({
        key: `${key}::port:${port.id}`,
        portId: port.id,
        port,
        label: port.name,
        slotCapacity: port.donder?.slotCount ?? null,
        totalPixels: portPixels,
        totalChannels: portChannels,
        routes: filtered
      });
    }

    if (unported.length > 0) {
      const indexed = unported.map((route, i) => makeIndexed(route, i, unported.length, false));
      const filtered = indexed.filter((item) => {
        if (needle === "" || controllerMatches) return true;
        return matchesQuery(controller.label, subtitle, "Missing port", item);
      });
      if (filtered.length > 0) {
        hasProblems = true;
        let portPixels = 0;
        let portChannels = 0;
        for (const item of filtered) {
          portPixels += item.pixels;
          portChannels += item.channels;
        }
        totalRoutes += filtered.length;
        totalPixels += portPixels;
        totalChannels += portChannels;
        ports.push({
          key: `${key}::missing-port`,
          portId: -1,
          port: null,
          label: "Missing port",
          slotCapacity: null,
          totalPixels: portPixels,
          totalChannels: portChannels,
          routes: filtered
        });
      }
    }

    if (onlyProblems && !hasProblems) continue;
    if (needle !== "" && !controllerMatches && totalRoutes === 0) continue;

    groups.push({
      key,
      controller,
      label: controller.label,
      subtitle,
      totalRoutes,
      totalPixels,
      totalChannels,
      hasProblems,
      ports
    });
  }

  if (orphanRoutes.length > 0) {
    const indexed = orphanRoutes.map((route, i) => makeIndexed(route, i, orphanRoutes.length, false));
    const filtered = indexed.filter((item) =>
      needle === "" || matchesQuery("Missing controller", "", "Missing port", item)
    );
    if (filtered.length > 0) {
      let totalPixels = 0;
      let totalChannels = 0;
      for (const item of filtered) {
        totalPixels += item.pixels;
        totalChannels += item.channels;
      }
      groups.push({
        key: "",
        controller: null,
        label: "Missing controller",
        subtitle: "Controller no longer exists",
        totalRoutes: filtered.length,
        totalPixels,
        totalChannels,
        hasProblems: true,
        ports: [{
          key: "::missing-port",
          portId: -1,
          port: null,
          label: "Missing port",
          slotCapacity: null,
          totalPixels,
          totalChannels,
          routes: filtered
        }]
      });
    }
  }

  return groups;
}

export function nextRouteId(routes: readonly GuiPixelRoute[]): number {
  let max = 0;
  for (const route of routes) {
    if (route.id > max) max = route.id;
  }
  return max + 1;
}

export function makeDefaultRoute(
  id: number,
  fixtureId: number,
  controller: SetupController,
  portId?: number,
  encoding?: GuiPixelRoute["encoding"]
): GuiPixelRoute {
  return {
    id,
    fixture: fixtureId,
    pixels: null,
    reverse: false,
    controller: controller.sourceRef,
    port: portId ?? firstPort(controller),
    start: { type: "next" },
    encoding: encoding ?? { type: "rgb", order: [...RGB_ORDER] },
    gamma: 1,
    brightness: 1,
    dither: false
  };
}

/** Swap `routeId` with its adjacent sibling on the same `(controller, port)` chain. */
export function reorderRouteOnPort(
  routes: readonly GuiPixelRoute[],
  routeId: number,
  delta: -1 | 1
): GuiPixelRoute[] | null {
  const target = routes.find((route) => route.id === routeId);
  if (target === undefined) return null;
  const siblingIndices: number[] = [];
  for (let i = 0; i < routes.length; i += 1) {
    const item = routes[i];
    if (item !== undefined && sameGuiObject(item.controller, target.controller) && item.port === target.port) {
      siblingIndices.push(i);
    }
  }
  const pos = siblingIndices.findIndex((idx) => routes[idx]?.id === routeId);
  const swapPos = pos + delta;
  if (pos < 0 || swapPos < 0 || swapPos >= siblingIndices.length) return null;
  const a = siblingIndices[pos];
  const b = siblingIndices[swapPos];
  if (a === undefined || b === undefined) return null;
  const next = [...routes];
  const routeA = next[a];
  const routeB = next[b];
  if (routeA === undefined || routeB === undefined) return null;
  next[a] = routeB;
  next[b] = routeA;
  return next;
}

/**
 * Move `sourceId` onto `(targetController, targetPort)`, inserting immediately
 * before `beforeRouteId` (or at the end of that port's routes if null).
 */
export function moveRouteToTarget(
  routes: readonly GuiPixelRoute[],
  sourceId: number,
  targetController: GuiObjectRef,
  targetPort: number,
  beforeRouteId: number | null
): GuiPixelRoute[] | null {
  if (sourceId === beforeRouteId) return null;
  const sourceIndex = routes.findIndex((route) => route.id === sourceId);
  if (sourceIndex < 0) return null;
  const source = routes[sourceIndex];
  if (source === undefined) return null;
  const updated: GuiPixelRoute = sameGuiObject(source.controller, targetController) && source.port === targetPort
    ? source
    : { ...source, controller: targetController, port: targetPort };

  const without = routes.filter((route) => route.id !== sourceId);
  let insertAt = without.length;
  if (beforeRouteId !== null) {
    const idx = without.findIndex((route) => route.id === beforeRouteId);
    if (idx >= 0) insertAt = idx;
  } else {
    // Insert right after the last route currently on `(targetController, targetPort)`.
    for (let i = without.length - 1; i >= 0; i -= 1) {
      const candidate = without[i];
      if (candidate !== undefined && sameGuiObject(candidate.controller, targetController) && candidate.port === targetPort) {
        insertAt = i + 1;
        break;
      }
    }
  }
  const next = [...without.slice(0, insertAt), updated, ...without.slice(insertAt)];
  if (
    next.length === routes.length
    && next.every((item, i) => {
      const prev = routes[i];
      return prev !== undefined
        && item.id === prev.id
        && item.port === prev.port
        && sameGuiObject(item.controller, prev.controller);
    })
  ) {
    return null;
  }
  return next;
}
