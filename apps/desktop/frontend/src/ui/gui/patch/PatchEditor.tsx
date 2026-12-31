import { desktop } from "#host";
import {
  AlertTriangle,
  ArrowDown,
  ArrowUp,
  Cable,
  ChevronDown,
  ChevronRight,
  ChevronsDownUp,
  ChevronsUpDown,
  CircuitBoard,
  ExternalLink,
  GripVertical,
  Lightbulb,
  Plus,
  Square,
  Unplug,
  X
} from "lucide-react";
import { useMemo, useState, type DragEvent, type MouseEvent } from "react";
import { useAppStore } from "../../../store";
import { THEME_METRICS } from "../../../theme";
import type { GuiPixelRoute, PatchFixtureTarget, PatchGuiDocument, SetupController } from "../../../types";
import { guiObjectKey } from "../../../workspace/guiIdentity";
import { navigateToGuiObject } from "../../../workspace/navigation";
import { countOf } from "../../count";
import { Button, ContextMenuArea, IconButton, MenuButton, Select, Tabs, TextField, type TabOption } from "../../kit";
import { put, site } from "../edits";
import { outputTestEntries, stopOutputTest, useOutputTesting } from "../outputTest";
import { PatchInspector } from "./PatchInspector";
import {
  RGBW_ORDER,
  RGB_ORDER,
  WHITE,
  buildControllerGroups,
  buildPatchIndex,
  firstPort,
  makeDefaultRoute,
  moveRouteToTarget,
  nextRouteId,
  portLabel,
  reorderRouteOnPort,
  type IndexedRoute
} from "./patchModel";

type PatchTab = "routes" | "unpatched";
type QuickEncoding = "rgb" | "rgbw" | "channels";

const QUICK_ENCODINGS = [
  { value: "rgb", label: "RGB (GRB)" },
  { value: "rgbw", label: "RGBW (GRBW)" },
  { value: "channels", label: "Channels" }
] as const;

function quickEncodingValue(kind: QuickEncoding): GuiPixelRoute["encoding"] {
  switch (kind) {
    case "rgb": return { type: "rgb", order: [...RGB_ORDER] };
    case "rgbw": return { type: "rgbw", order: [...RGBW_ORDER] };
    case "channels": return { type: "channels", colors: [WHITE] };
  }
}

/**
 * The project's outputs: a compact Controller -> Port patching table paired
 * with a right-hand route/batch inspector and an Unpatched fixtures quick-patch
 * view. Controllers start collapsed so large shows open instantaneously.
 */
export function PatchEditor({
  document
}: {
  document: PatchGuiDocument;
}) {
  const [tab, setTab] = useState<PatchTab>("routes");
  const [query, setQuery] = useState("");
  const [onlyProblems, setOnlyProblems] = useState(false);
  const [expandedControllers, setExpandedControllers] = useState<ReadonlySet<string>>(() => new Set());
  const [selectedIds, setSelectedIds] = useState<readonly number[]>([]);
  const [anchorId, setAnchorId] = useState<number | null>(null);
  const [menuRoute, setMenuRoute] = useState<number | null>(null);
  const [draggingRouteId, setDraggingRouteId] = useState<number | null>(null);
  const [dropBeforeRouteId, setDropBeforeRouteId] = useState<number | null>(null);
  const [dropPortKey, setDropPortKey] = useState<string | null>(null);
  const [quickControllerKey, setQuickControllerKey] = useState<string>("");
  const [quickPortId, setQuickPortId] = useState<number | null>(null);
  const [quickEncoding, setQuickEncoding] = useState<QuickEncoding>("rgb");

  const testing = useOutputTesting();
  const request = useAppStore((state) => state.guiRequest);
  const revision = useAppStore((state) => state.guiDocumentRevision);
  const pending = useAppStore((state) => state.guiEditPending);
  const testDisabled = pending || request === null || revision !== request.projectRevision;

  const index = useMemo(() => buildPatchIndex(document), [document]);
  const groups = useMemo(
    () => buildControllerGroups(document, index, query, onlyProblems),
    [document, index, query, onlyProblems]
  );

  const visibleRouteIds = useMemo(() => {
    const forceExpand = query.trim() !== "" || onlyProblems;
    const ids: number[] = [];
    for (const group of groups) {
      if (!forceExpand && !expandedControllers.has(group.key)) continue;
      for (const port of group.ports) {
        for (const item of port.routes) {
          ids.push(item.route.id);
        }
      }
    }
    return ids;
  }, [expandedControllers, groups, onlyProblems, query]);

  const filteredUnpatched = useMemo(() => {
    const needle = query.trim().toLowerCase();
    if (needle === "") return index.unpatchedFixtures;
    return index.unpatchedFixtures.filter((fixture) => fixture.name.toLowerCase().includes(needle));
  }, [index.unpatchedFixtures, query]);

  const liveSelectedIds = useMemo(
    () => selectedIds.filter((id) => index.routeById.has(id)),
    [index.routeById, selectedIds]
  );
  const selectedSet = useMemo(() => new Set(liveSelectedIds), [liveSelectedIds]);

  const routable = document.controllers.length > 0 && document.fixtures.some((fixture) => fixture.pixelCount > 0);
  const forceExpand = query.trim() !== "" || onlyProblems;
  const allExpanded = groups.length > 0 && groups.every((group) => expandedControllers.has(group.key));

  const putRoutes = (routes: GuiPixelRoute[]) => void put(site(null), { type: "routes", routes });

  const expandController = (key: string) => {
    setExpandedControllers((prev) => {
      if (prev.has(key)) return prev;
      const next = new Set(prev);
      next.add(key);
      return next;
    });
  };

  const toggleController = (key: string) => {
    setExpandedControllers((prev) => {
      const next = new Set(prev);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  };

  const addRouteOn = (controller?: SetupController, portId?: number, fixtureId?: number) => {
    const targetController = controller ?? document.controllers[0];
    const targetFixture = fixtureId
      ?? index.unpatchedFixtures[0]?.id
      ?? document.fixtures.find((fixture) => fixture.pixelCount > 0)?.id;
    if (targetController === undefined || targetFixture === undefined) return;
    const id = nextRouteId(document.routes);
    const route = makeDefaultRoute(id, targetFixture, targetController, portId);
    putRoutes([...document.routes, route]);
    expandController(guiObjectKey(targetController.sourceRef));
    setSelectedIds([id]);
    setAnchorId(id);
  };

  const handleRowClick = (event: MouseEvent, routeId: number) => {
    if (event.shiftKey && anchorId !== null) {
      const start = visibleRouteIds.indexOf(anchorId);
      const end = visibleRouteIds.indexOf(routeId);
      if (start >= 0 && end >= 0) {
        const low = Math.min(start, end);
        const high = Math.max(start, end);
        setSelectedIds(visibleRouteIds.slice(low, high + 1));
        return;
      }
    }
    if (event.ctrlKey || event.metaKey) {
      setSelectedIds((prev) => {
        const live = prev.filter((id) => index.routeById.has(id));
        return live.includes(routeId) ? live.filter((id) => id !== routeId) : [...live, routeId];
      });
      setAnchorId(routeId);
      return;
    }
    setSelectedIds([routeId]);
    setAnchorId(routeId);
  };

  const handleReorder = (routeId: number, delta: -1 | 1) => {
    const next = reorderRouteOnPort(document.routes, routeId, delta);
    if (next !== null) putRoutes(next);
  };

  const handleRemoveRoutes = (ids: readonly number[]) => {
    const removeSet = new Set(ids);
    putRoutes(document.routes.filter((route) => !removeSet.has(route.id)));
    setSelectedIds((prev) => prev.filter((id) => !removeSet.has(id)));
  };

  const handleChangeRoute = (next: GuiPixelRoute) => {
    putRoutes(document.routes.map((item) => item.id === next.id ? next : item));
  };

  const handleBatchChange = (updater: (route: GuiPixelRoute) => GuiPixelRoute) => {
    putRoutes(document.routes.map((item) => selectedSet.has(item.id) ? updater(item) : item));
  };

  const clearDragState = () => {
    setDraggingRouteId(null);
    setDropBeforeRouteId(null);
    setDropPortKey(null);
  };

  const handleRowDragStart = (event: DragEvent, routeId: number) => {
    setDraggingRouteId(routeId);
    event.dataTransfer.effectAllowed = "move";
    event.dataTransfer.setData("text/plain", String(routeId));
  };

  const handleRowDragOver = (event: DragEvent, targetRouteId: number) => {
    if (draggingRouteId === null || draggingRouteId === targetRouteId) return;
    event.preventDefault();
    event.dataTransfer.dropEffect = "move";
    setDropBeforeRouteId(targetRouteId);
    setDropPortKey(null);
  };

  const handleRowDrop = (event: DragEvent, controller: SetupController, portId: number, beforeRouteId: number) => {
    event.preventDefault();
    if (draggingRouteId === null) return;
    const next = moveRouteToTarget(document.routes, draggingRouteId, controller.sourceRef, portId, beforeRouteId);
    clearDragState();
    if (next !== null) putRoutes(next);
  };

  const handlePortDragOver = (event: DragEvent, portKey: string) => {
    if (draggingRouteId === null) return;
    event.preventDefault();
    event.dataTransfer.dropEffect = "move";
    setDropBeforeRouteId(null);
    setDropPortKey(portKey);
  };

  const handlePortDrop = (event: DragEvent, controller: SetupController, portId: number) => {
    event.preventDefault();
    if (draggingRouteId === null) return;
    const next = moveRouteToTarget(document.routes, draggingRouteId, controller.sourceRef, portId, null);
    clearDragState();
    if (next !== null) putRoutes(next);
  };

  // Resolved target controller & port for the Unpatched quick-patch bar.
  const quickController = index.controllerByKey.get(quickControllerKey) ?? document.controllers[0];
  const resolvedQuickPort = quickController === undefined
    ? 0
    : (quickPortId !== null && quickController.ports.some((port) => port.id === quickPortId)
      ? quickPortId
      : firstPort(quickController));

  const patchFixtures = (fixtures: readonly PatchFixtureTarget[]) => {
    if (quickController === undefined || fixtures.length === 0) return;
    let nextId = nextRouteId(document.routes);
    const encoding = quickEncodingValue(quickEncoding);
    const added = fixtures.map((fixture) => {
      const route = makeDefaultRoute(nextId, fixture.id, quickController, resolvedQuickPort, encoding);
      nextId += 1;
      return route;
    });
    putRoutes([...document.routes, ...added]);
    const lastAdded = added[added.length - 1];
    if (lastAdded !== undefined) {
      setSelectedIds([lastAdded.id]);
      setAnchorId(lastAdded.id);
    }
    expandController(guiObjectKey(quickController.sourceRef));
  };

  const tabOptions: TabOption<PatchTab>[] = [
    { value: "routes", label: `Routes (${document.routes.length})`, icon: Cable },
    { value: "unpatched", label: `Unpatched (${index.unpatchedFixtures.length})`, icon: Unplug }
  ];

  return (
    <div className="patch-workspace">
      <div className="patch-main">
        <header className="patch-header">
          <div className="patch-header-top">
            <div className="patch-header-title">
              <h2>Outputs</h2>
              <span className="patch-header-meta">
                {countOf(document.controllers.length, "controller")} · {countOf(document.routes.length, "route")}
              </span>
            </div>
            <div className="patch-header-actions">
              {testing && (
                <Button variant="ghost" icon={Square} onClick={stopOutputTest}>
                  Stop test
                </Button>
              )}
              {tab === "routes" && (
                <Button
                  variant="primary"
                  icon={Plus}
                  disabled={pending || !routable}
                  onClick={() => { addRouteOn(); }}
                >
                  Add route
                </Button>
              )}
            </div>
          </div>

          <div className="patch-toolbar">
            <Tabs value={tab} options={tabOptions} onChange={setTab} name="Outputs view" />
            <div className="patch-toolbar-right">
              <TextField
                live
                className="patch-search-field"
                name="Filter outputs"
                placeholder={tab === "routes" ? "Filter fixture, controller, port, U1…" : "Filter unpatched fixtures…"}
                value={query}
                onCommit={setQuery}
                onCancel={() => { setQuery(""); }}
              />
              {tab === "routes" && index.problemRouteCount > 0 && (
                <Button
                  variant={onlyProblems ? "primary" : "ghost"}
                  icon={AlertTriangle}
                  onClick={() => { setOnlyProblems((prev) => !prev); }}
                >
                  {countOf(index.problemRouteCount, "issue")}
                </Button>
              )}
              {tab === "routes" && groups.length > 0 && !forceExpand && (
                <Button
                  variant="ghost"
                  icon={allExpanded ? ChevronsDownUp : ChevronsUpDown}
                  onClick={() => {
                    setExpandedControllers(allExpanded ? new Set() : new Set(groups.map((group) => group.key)));
                  }}
                >
                  {allExpanded ? "Collapse all" : "Expand all"}
                </Button>
              )}
            </div>
          </div>
        </header>

        {tab === "routes" ? (
          <ContextMenuArea
            entries={menuRoute === null ? [] : outputTestEntries({ type: "route", route: menuRoute }, testDisabled, testing)}
          >
            <div
              className="patch-scroll"
              onContextMenuCapture={(event) => {
                const row = event.target instanceof Element ? event.target.closest("[data-route]") : null;
                setMenuRoute(row === null ? null : Number(row.getAttribute("data-route")));
              }}
            >
              {groups.length === 0 ? (
                <div className="patch-empty">
                  {document.controllers.length === 0 ? (
                    <p>Add a controller in the Project Hub before patching fixture outputs.</p>
                  ) : query.trim() !== "" || onlyProblems ? (
                    <p>No routes match the current filter.</p>
                  ) : (
                    <p>No output routes yet. Add a route or switch to Unpatched to wire fixtures.</p>
                  )}
                </div>
              ) : (
                groups.map((group) => {
                  const expanded = forceExpand || expandedControllers.has(group.key);
                  return (
                    <section key={group.key || "__missing__"} className={expanded ? "patch-controller is-expanded" : "patch-controller"}>
                      <div className="patch-controller-header">
                        <button
                          type="button"
                          className="patch-controller-toggle"
                          aria-expanded={expanded}
                          onClick={() => { toggleController(group.key); }}
                        >
                          {expanded
                            ? <ChevronDown size={THEME_METRICS.iconSizeSmall} aria-hidden />
                            : <ChevronRight size={THEME_METRICS.iconSizeSmall} aria-hidden />}
                          <CircuitBoard size={THEME_METRICS.iconSizeSmall} aria-hidden className="patch-controller-icon" />
                          <span className="patch-controller-name">{group.label}</span>
                          <span className="patch-controller-subtitle">{group.subtitle}</span>
                        </button>
                        <div className="patch-controller-meta">
                          {group.hasProblems && (
                            <span className="patch-issue-pill" title="One or more routes on this controller have issues">
                              <AlertTriangle size={THEME_METRICS.iconSizeExtraSmall} aria-hidden />
                            </span>
                          )}
                          <span className="patch-controller-counts">
                            {countOf(group.totalRoutes, "route")} · {group.totalPixels.toLocaleString()} px
                          </span>
                          {group.controller !== null && (
                            <div className="patch-controller-actions">
                              <IconButton
                                icon={Plus}
                                label={`Add route to ${group.label}`}
                                disabled={pending || !routable}
                                onClick={() => {
                                  if (group.controller !== null) addRouteOn(group.controller);
                                }}
                              />
                              <IconButton
                                icon={ExternalLink}
                                label={`Open ${group.label}`}
                                onClick={() => {
                                  if (group.controller !== null) void navigateToGuiObject(group.controller.sourceRef, { pushReturn: true });
                                }}
                              />
                            </div>
                          )}
                        </div>
                      </div>

                      {expanded && (
                        <div className="patch-controller-body">
                          {group.ports.length === 0 ? (
                            <div className="patch-port-empty">No ports configured on this controller.</div>
                          ) : (
                            group.ports.map((port) => {
                              const overCapacity = port.slotCapacity !== null && port.totalChannels > port.slotCapacity;
                              const isPortDropTarget = dropPortKey === port.key;
                              return (
                                <div
                                  key={port.key}
                                  className={isPortDropTarget ? "patch-port is-drop-target" : "patch-port"}
                                  onDragOver={(event) => {
                                    if (group.controller !== null && port.port !== null) {
                                      handlePortDragOver(event, port.key);
                                    }
                                  }}
                                  onDrop={(event) => {
                                    if (group.controller !== null && port.port !== null) {
                                      handlePortDrop(event, group.controller, port.portId);
                                    }
                                  }}
                                >
                                  <div className="patch-port-header">
                                    <span className="patch-port-name">{port.label}</span>
                                    <span className={overCapacity ? "patch-port-stats is-over" : "patch-port-stats"}>
                                      {countOf(port.routes.length, "route")}
                                      {" · "}
                                      {port.slotCapacity !== null
                                        ? `${port.totalChannels.toLocaleString()} / ${port.slotCapacity.toLocaleString()} ch`
                                        : `${port.totalChannels.toLocaleString()} ch`}
                                    </span>
                                    {group.controller !== null && port.port !== null && (
                                      <button
                                        type="button"
                                        className="patch-port-add"
                                        disabled={pending || !routable}
                                        onClick={() => {
                                          if (group.controller !== null) addRouteOn(group.controller, port.portId);
                                        }}
                                      >
                                        <Plus size={THEME_METRICS.iconSizeExtraSmall} aria-hidden />
                                        Add
                                      </button>
                                    )}
                                  </div>

                                  {port.routes.length === 0 ? (
                                    <div className="patch-port-empty">No routes on this port</div>
                                  ) : (
                                    <div className="patch-port-rows">
                                      {port.routes.map((item) => (
                                        <RouteTableRow
                                          key={item.route.id}
                                          item={item}
                                          selected={selectedSet.has(item.route.id)}
                                          dragging={draggingRouteId === item.route.id}
                                          dropBefore={dropBeforeRouteId === item.route.id}
                                          canReorder={!pending && group.controller !== null && port.port !== null && !forceExpand}
                                          disabled={pending}
                                          testDisabled={testDisabled}
                                          testing={testing}
                                          onClick={(event) => { handleRowClick(event, item.route.id); }}
                                          onMove={(delta) => { handleReorder(item.route.id, delta); }}
                                          onRemove={() => { handleRemoveRoutes([item.route.id]); }}
                                          onDragStart={(event) => { handleRowDragStart(event, item.route.id); }}
                                          onDragOver={(event) => { handleRowDragOver(event, item.route.id); }}
                                          onDrop={(event) => {
                                            if (group.controller !== null && port.port !== null) {
                                              handleRowDrop(event, group.controller, port.portId, item.route.id);
                                            }
                                          }}
                                          onDragEnd={clearDragState}
                                        />
                                      ))}
                                    </div>
                                  )}
                                </div>
                              );
                            })
                          )}
                        </div>
                      )}
                    </section>
                  );
                })
              )}
            </div>
          </ContextMenuArea>
        ) : (
          <div className="patch-unpatched">
            {document.controllers.length > 0 && (
              <div className="patch-quick-bar">
                <span className="patch-quick-label">Patch onto</span>
                <Select
                  name="Target controller"
                  value={quickController === undefined ? "" : guiObjectKey(quickController.sourceRef)}
                  disabled={pending}
                  onChange={(key) => {
                    setQuickControllerKey(key);
                    const next = index.controllerByKey.get(key);
                    setQuickPortId(next === undefined ? null : firstPort(next));
                  }}
                  options={document.controllers.map((controller) => ({
                    value: guiObjectKey(controller.sourceRef),
                    label: controller.label
                  }))}
                />
                {quickController !== undefined && (
                  <Select
                    name="Target port"
                    value={String(resolvedQuickPort)}
                    disabled={pending || quickController.ports.length === 0}
                    onChange={(value) => { setQuickPortId(Number(value)); }}
                    options={quickController.ports.map((port) => ({
                      value: String(port.id),
                      label: portLabel(port)
                    }))}
                  />
                )}
                <Select
                  name="Default encoding"
                  value={quickEncoding}
                  disabled={pending}
                  onChange={(value) => { setQuickEncoding(value); }}
                  options={QUICK_ENCODINGS}
                />
                <Button
                  variant="primary"
                  icon={Plus}
                  disabled={pending || quickController === undefined || filteredUnpatched.length === 0}
                  onClick={() => { patchFixtures(filteredUnpatched); }}
                >
                  Patch all ({filteredUnpatched.length})
                </Button>
              </div>
            )}

            <div className="patch-scroll">
              {filteredUnpatched.length === 0 ? (
                <div className="patch-empty">
                  {index.unpatchedFixtures.length === 0 ? (
                    <p>Every fixture in the layout has at least one output route.</p>
                  ) : (
                    <p>No unpatched fixtures match “{query}”.</p>
                  )}
                </div>
              ) : (
                <div className="patch-unpatched-list">
                  {filteredUnpatched.map((fixture) => {
                    const chPerPixel = quickEncoding === "rgbw" ? 4 : quickEncoding === "channels" ? 1 : 3;
                    return (
                      <div key={fixture.id} className="patch-unpatched-row">
                        <span className="patch-unpatched-name">{fixture.name}</span>
                        <span className="patch-unpatched-meta">
                          {fixture.pixelCount.toLocaleString()} px · {(fixture.pixelCount * chPerPixel).toLocaleString()} ch
                        </span>
                        <Button
                          variant="ghost"
                          icon={Plus}
                          disabled={pending || quickController === undefined}
                          onClick={() => { patchFixtures([fixture]); }}
                        >
                          Patch
                        </Button>
                      </div>
                    );
                  })}
                </div>
              )}
            </div>
          </div>
        )}
      </div>

      <PatchInspector
        document={document}
        index={index}
        selectedIds={liveSelectedIds}
        disabled={pending}
        testDisabled={testDisabled}
        testing={testing}
        onChangeRoute={handleChangeRoute}
        onBatchChange={handleBatchChange}
        onRemoveRoutes={handleRemoveRoutes}
        onClearSelection={() => { setSelectedIds([]); setAnchorId(null); }}
      />
    </div>
  );
}

function RouteTableRow({
  item,
  selected,
  dragging,
  dropBefore,
  canReorder,
  disabled,
  testDisabled,
  testing,
  onClick,
  onMove,
  onRemove,
  onDragStart,
  onDragOver,
  onDrop,
  onDragEnd
}: {
  item: IndexedRoute;
  selected: boolean;
  dragging: boolean;
  dropBefore: boolean;
  canReorder: boolean;
  disabled: boolean;
  testDisabled: boolean;
  testing: boolean;
  onClick: (event: MouseEvent) => void;
  onMove: (delta: -1 | 1) => void;
  onRemove: () => void;
  onDragStart: (event: DragEvent) => void;
  onDragOver: (event: DragEvent) => void;
  onDrop: (event: DragEvent) => void;
  onDragEnd: () => void;
}) {
  const { route } = item;
  const span = route.pixels;
  const className = [
    "patch-route-row",
    selected ? "is-selected" : "",
    item.hasIssue ? "is-issue" : "",
    dragging ? "is-dragging" : "",
    dropBefore ? "is-drop-before" : ""
  ].filter(Boolean).join(" ");

  const title = `${item.fixtureName}${item.labels === null ? "" : ` · ${item.labels.full}`} · ${item.order}`;
  const testEntries = desktop ? outputTestEntries({ type: "route", route: route.id }, testDisabled, testing) : [];

  return (
    <div
      className={className}
      data-route={route.id}
      title={title}
      draggable={canReorder}
      onClick={onClick}
      onDragStart={onDragStart}
      onDragOver={onDragOver}
      onDrop={onDrop}
      onDragEnd={onDragEnd}
    >
      <span className={canReorder ? "patch-route-grip" : "patch-route-grip is-disabled"} aria-hidden>
        <GripVertical size={THEME_METRICS.iconSizeExtraSmall} />
      </span>

      <span className="patch-route-fixture">
        {item.hasIssue && <AlertTriangle size={THEME_METRICS.iconSizeExtraSmall} aria-hidden className="patch-route-issue-icon" />}
        <span className="patch-route-fixture-name">{item.fixtureName}</span>
        {span !== null && (
          <span className="patch-route-tag">
            {span.start + 1}–{span.start + span.count}
          </span>
        )}
        {route.reverse && <span className="patch-route-tag">Rev</span>}
        {route.start.type === "channel" && (
          <span className="patch-route-tag">@{route.start.channel + 1}</span>
        )}
      </span>

      <span className="patch-route-pixels">{item.pixels} px</span>
      <span className="patch-route-place">{item.labels?.compact ?? "Unplaced"}</span>
      <span className="patch-route-order">{item.order}</span>

      <span className="patch-route-actions" onClick={(event) => { event.stopPropagation(); }}>
        {canReorder && (
          <>
            <IconButton
              icon={ArrowUp}
              label="Move earlier on port"
              disabled={disabled || item.portIndex === 0}
              onClick={() => { onMove(-1); }}
            />
            <IconButton
              icon={ArrowDown}
              label="Move later on port"
              disabled={disabled || item.portIndex >= item.portCount - 1}
              onClick={() => { onMove(1); }}
            />
          </>
        )}
        {desktop && testEntries.length > 0 && (
          <MenuButton entries={testEntries}>
            <IconButton icon={Lightbulb} label="Test route" disabled={testDisabled} />
          </MenuButton>
        )}
        <IconButton icon={X} label="Remove route" danger disabled={disabled} onClick={onRemove} />
      </span>
    </div>
  );
}
