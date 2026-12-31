import { desktop } from "#host";
import { Lightbulb, Trash2, X } from "lucide-react";
import type { GuiField, GuiPixelRoute, PatchGuiDocument } from "../../../types";
import { guiObjectKey, sameGuiObject } from "../../../workspace/guiIdentity";
import { ColorPicker } from "../../ColorPicker";
import { countOf } from "../../count";
import { AddRow, Button, Field, IconButton, MenuButton, NumberField, Select, Toggle } from "../../kit";
import { outputTestEntries } from "../outputTest";
import { useFieldProblem } from "../problems";
import { ReferenceInput } from "../setup/PatchInputs";
import {
  ENCODINGS,
  MAX_CHANNEL_COLORS,
  RGBW_ORDER,
  RGBW_ORDERS,
  RGB_ORDER,
  RGB_ORDERS,
  STARTS,
  WHITE,
  firstPort,
  orderName,
  placeLabels,
  portLabel,
  routeChannelCount,
  routePixelCount,
  type PatchIndex
} from "./patchModel";

const MIXED = "__mixed__";

export function PatchInspector({
  document,
  index,
  selectedIds,
  disabled,
  testDisabled,
  testing,
  onChangeRoute,
  onBatchChange,
  onRemoveRoutes,
  onClearSelection
}: {
  document: PatchGuiDocument;
  index: PatchIndex;
  selectedIds: readonly number[];
  disabled: boolean;
  testDisabled: boolean;
  testing: boolean;
  onChangeRoute: (next: GuiPixelRoute) => void;
  onBatchChange: (updater: (route: GuiPixelRoute) => GuiPixelRoute) => void;
  onRemoveRoutes: (ids: readonly number[]) => void;
  onClearSelection: () => void;
}) {
  const selectedRoutes = selectedIds
    .map((id) => index.routeById.get(id))
    .filter((route): route is GuiPixelRoute => route !== undefined);

  if (selectedRoutes.length === 0) {
    return (
      <aside className="patch-inspector patch-inspector-empty" aria-label="Output inspector">
        <h3>Output Inspector</h3>
        <p className="patch-inspector-hint">
          Select a route to inspect and edit its wiring. Use Ctrl-click or Shift-click to batch-edit multiple routes.
        </p>
        <dl className="patch-summary-stats">
          <div><dt>Controllers</dt><dd>{document.controllers.length}</dd></div>
          <div><dt>Routes</dt><dd>{document.routes.length}</dd></div>
          <div><dt>Patched pixels</dt><dd>{index.totalPixels.toLocaleString()}</dd></div>
          <div><dt>Unpatched fixtures</dt><dd>{index.unpatchedFixtures.length}</dd></div>
          {index.problemRouteCount > 0 && (
            <div className="is-problem"><dt>Route issues</dt><dd>{index.problemRouteCount}</dd></div>
          )}
        </dl>
      </aside>
    );
  }

  return (
    <RouteInspector
      key={selectedRoutes.length === 1 ? selectedRoutes[0]?.id : "batch"}
      document={document}
      index={index}
      routes={selectedRoutes}
      disabled={disabled}
      testDisabled={testDisabled}
      testing={testing}
      onChangeRoute={onChangeRoute}
      onBatchChange={onBatchChange}
      onRemove={() => { onRemoveRoutes(selectedRoutes.map((route) => route.id)); }}
      onClear={onClearSelection}
    />
  );
}

function RouteInspector({
  document,
  index,
  routes,
  disabled,
  testDisabled,
  testing,
  onChangeRoute,
  onBatchChange,
  onRemove,
  onClear
}: {
  document: PatchGuiDocument;
  index: PatchIndex;
  routes: readonly GuiPixelRoute[];
  disabled: boolean;
  testDisabled: boolean;
  testing: boolean;
  onChangeRoute: (route: GuiPixelRoute) => void;
  onBatchChange: (updater: (route: GuiPixelRoute) => GuiPixelRoute) => void;
  onRemove: () => void;
  onClear: () => void;
}) {
  const single = routes.length === 1 ? (routes[0] ?? null) : null;
  const member = single !== null ? [{ type: "route", id: single.id } as const] : [];
  const problems = {
    target: useFieldProblem(member, { type: "target" }),
    pixels: useFieldProblem(member, { type: "pixels" }),
    controller: useFieldProblem(member, { type: "controller" }),
    port: useFieldProblem(member, { type: "port" }),
    firstChannel: useFieldProblem(member, { type: "firstChannel" }),
    colorOrder: useFieldProblem(member, { type: "colorOrder" }),
    gamma: useFieldProblem(member, { type: "gamma" }),
    brightness: useFieldProblem(member, { type: "brightness" })
  } satisfies Partial<Record<GuiField["type"], string | null>>;
  const error = (field: keyof typeof problems) => problems[field];

  const apply = (updater: (route: GuiPixelRoute) => GuiPixelRoute) => {
    if (single !== null) onChangeRoute(updater(single));
    else onBatchChange(updater);
  };
  const shared = <T,>(pick: (route: GuiPixelRoute) => T): T | null => {
    const first = routes[0];
    if (first === undefined) return null;
    const value = pick(first);
    return routes.every((route) => pick(route) === value) ? value : null;
  };

  const target = single !== null ? index.fixtureById.get(single.fixture) : undefined;
  const place = single !== null ? index.placementByRoute.get(single.id) : undefined;
  const labels = place === undefined ? null : placeLabels(place);
  const span = single?.pixels ?? null;
  const testEntries = single !== null
    ? outputTestEntries({ type: "route", route: single.id }, testDisabled, testing)
    : [];

  const controllerKey = shared((route) => guiObjectKey(route.controller));
  const controller = controllerKey === null ? undefined : index.controllerByKey.get(controllerKey);
  const port = controller === undefined ? null : shared((route) => route.port);
  const encodingType = shared((route) => route.encoding.type);
  const order = shared((route) => route.encoding.type === "channels" ? "" : orderName(route.encoding.order));
  const reverse = shared((route) => route.reverse);
  const dither = shared((route) => route.dither);
  const gamma = shared((route) => route.gamma);
  const brightness = shared((route) => route.brightness);

  const totalPixels = routes.reduce((sum, r) => sum + routePixelCount(r, index.fixtureById.get(r.fixture)), 0);
  const totalChannels = routes.reduce((sum, r) => sum + routeChannelCount(r, index.fixtureById.get(r.fixture)), 0);

  return (
    <aside className="patch-inspector" aria-label={single !== null ? "Route inspector" : "Batch route inspector"}>
      <header className="patch-inspector-header">
        <div className="patch-inspector-title">
          <h3>{single !== null ? (target?.name ?? "Missing fixture") : `${countOf(routes.length, "route")} selected`}</h3>
          <span className="patch-inspector-placement" title={labels?.full}>
            {single !== null
              ? `${labels?.compact ?? "Unplaced"} · ${routePixelCount(single, target)} px`
              : `${totalPixels.toLocaleString()} px · ${totalChannels.toLocaleString()} ch`}
          </span>
        </div>
        <div className="patch-inspector-actions">
          {single !== null ? (
            desktop && testEntries.length > 0 && (
              <MenuButton entries={testEntries}>
                <IconButton icon={Lightbulb} label="Test output" disabled={testDisabled} />
              </MenuButton>
            )
          ) : (
            <Button variant="ghost" onClick={onClear}>Clear</Button>
          )}
          <IconButton
            icon={Trash2}
            label={single !== null ? "Remove route" : `Remove ${countOf(routes.length, "route")}`}
            danger
            disabled={disabled}
            onClick={onRemove}
          />
        </div>
      </header>
      <div className="patch-inspector-scroll">
        {single !== null && (
          <div className="patch-inspector-group">
            <h4>Target</h4>
            <Field label="Fixture" error={error("target")}>
              <Select
                name="Fixture"
                searchable
                searchPlaceholder="Filter fixtures…"
                value={String(single.fixture)}
                disabled={disabled}
                invalid={error("target") !== null}
                onChange={(fixtureId) => { onChangeRoute({ ...single, fixture: Number(fixtureId), pixels: null }); }}
                options={[
                  ...(target === undefined ? [{ value: String(single.fixture), label: "Missing fixture", disabled: true }] : []),
                  ...index.sortedFixtures.map((fixture) => ({
                    value: String(fixture.id),
                    label: fixture.name,
                    detail: `${fixture.pixelCount} px`,
                    ...(index.patchedFixtureIds.has(fixture.id) ? {} : { tag: "Unpatched" })
                  }))
                ]}
              />
            </Field>
            <div className="patch-inspector-row">
              <Field label="Partial" tip="Route only part of the pixel wiring">
                <Toggle
                  name="Partial"
                  checked={span !== null}
                  disabled={disabled}
                  onChange={(checked) => {
                    onChangeRoute({ ...single, pixels: checked ? { start: 0, count: target?.pixelCount ?? 0 } : null });
                  }}
                />
              </Field>
              <Field label="Reverse" tip="Send the pixels last first, for wiring that runs against the fixture's pixel order">
                <Toggle
                  name="Reverse"
                  checked={single.reverse}
                  disabled={disabled}
                  onChange={(nextReverse) => { onChangeRoute({ ...single, reverse: nextReverse }); }}
                />
              </Field>
            </div>
            {span !== null && (
              <div className="patch-inspector-row">
                <Field label="First pixel" error={error("pixels")}>
                  <NumberField
                    name="First pixel"
                    value={span.start + 1}
                    step={1}
                    min={1}
                    integer
                    disabled={disabled}
                    invalid={error("pixels") !== null}
                    onCommit={(start) => { onChangeRoute({ ...single, pixels: { ...span, start: start - 1 } }); }}
                  />
                </Field>
                <Field label="Pixel count" error={error("pixels")}>
                  <NumberField
                    name="Pixel count"
                    value={span.count}
                    step={1}
                    min={1}
                    integer
                    disabled={disabled}
                    invalid={error("pixels") !== null}
                    onCommit={(count) => { onChangeRoute({ ...single, pixels: { ...span, count } }); }}
                  />
                </Field>
              </div>
            )}
          </div>
        )}

        <div className="patch-inspector-group">
          <h4>Wiring</h4>
          {single !== null ? (
            <ReferenceInput
              label="Controller"
              value={single.controller}
              disabled={disabled}
              error={error("controller")}
              choices={document.controllers.map((item) => ({ reference: item.sourceRef, label: item.label }))}
              onChange={(reference) => {
                const next = document.controllers.find((item) => sameGuiObject(item.sourceRef, reference));
                onChangeRoute({ ...single, controller: reference, port: firstPort(next) });
              }}
            />
          ) : (
            <Field label="Controller">
              <Select
                name="Controller"
                value={controllerKey ?? MIXED}
                disabled={disabled}
                onChange={(key) => {
                  const next = index.controllerByKey.get(key);
                  if (next !== undefined) apply((r) => ({ ...r, controller: next.sourceRef, port: firstPort(next) }));
                }}
                options={[
                  ...(controllerKey === null ? [{ value: MIXED, label: "Mixed", disabled: true }] : []),
                  ...document.controllers.map((item) => ({ value: guiObjectKey(item.sourceRef), label: item.label }))
                ]}
              />
            </Field>
          )}
          {(single !== null || controller !== undefined) && (
            <Field label="Port" error={error("port")}>
              <Select
                name="Port"
                value={single !== null ? String(single.port) : (port === null ? MIXED : String(port))}
                disabled={disabled}
                invalid={error("port") !== null}
                onChange={(value) => {
                  const portId = Number(value);
                  apply((r) => ({ ...r, port: portId }));
                }}
                options={[
                  ...(single !== null
                    ? (controller?.ports.some((item) => item.id === single.port) === true
                      ? []
                      : [{ value: String(single.port), label: "Choose", disabled: true }])
                    : (port === null ? [{ value: MIXED, label: "Mixed", disabled: true }] : [])),
                  ...(controller?.ports ?? []).map((item) => ({ value: String(item.id), label: portLabel(item) }))
                ]}
              />
            </Field>
          )}
          {single !== null && (
            <div className="patch-inspector-row">
              <Field label="Start" tip="After the output before it on its port, or at a channel">
                <Select
                  name="Start"
                  value={single.start.type}
                  options={STARTS}
                  disabled={disabled}
                  onChange={(type) => {
                    onChangeRoute({ ...single, start: type === "next" ? { type } : { type, channel: 0 } });
                  }}
                />
              </Field>
              {single.start.type === "channel" && (
                <Field
                  label="First channel"
                  error={error("firstChannel")}
                  {...(controller?.config.type === "donder" ? {} : { tip: "Counted across all the controller's universes" })}
                >
                  <NumberField
                    name="First channel"
                    value={single.start.channel + 1}
                    step={1}
                    min={1}
                    integer
                    disabled={disabled}
                    invalid={error("firstChannel") !== null}
                    onCommit={(value) => { onChangeRoute({ ...single, start: { type: "channel", channel: value - 1 } }); }}
                  />
                </Field>
              )}
            </div>
          )}
        </div>

        <div className="patch-inspector-group">
          <h4>Encoding &amp; Output</h4>
          <div className={single !== null ? "patch-inspector-row" : undefined}>
            <Field label="Encoding">
              <Select
                name="Encoding"
                value={encodingType ?? MIXED}
                disabled={disabled}
                onChange={(type) => {
                  if (type === MIXED) return;
                  apply((r) => ({
                    ...r,
                    encoding: type === "rgb"
                      ? { type: "rgb", order: [...RGB_ORDER] }
                      : type === "rgbw"
                        ? { type: "rgbw", order: [...RGBW_ORDER] }
                        : { type: "channels", colors: [WHITE] }
                  }));
                }}
                options={[
                  ...(encodingType === null ? [{ value: MIXED, label: "Mixed", disabled: true }] : []),
                  ...ENCODINGS
                ]}
              />
            </Field>
            {(encodingType === "rgb" || encodingType === "rgbw") && (
              <Field
                label="Color order"
                {...(single !== null ? { tip: "The colors each pixel reads, in channel order; WS2811 and WS2812 pixels are GRB" } : {})}
                error={error("colorOrder")}
              >
                <Select
                  name="Color order"
                  value={order !== null && order !== "" ? order : MIXED}
                  disabled={disabled}
                  invalid={error("colorOrder") !== null}
                  onChange={(name) => {
                    const encoding = encodingType === "rgb"
                      ? RGB_ORDERS.find((candidate) => orderName(candidate.order) === name)
                      : RGBW_ORDERS.find((candidate) => orderName(candidate.order) === name);
                    if (encoding !== undefined) apply((r) => ({ ...r, encoding }));
                  }}
                  options={[
                    ...(order === null ? [{ value: MIXED, label: "Mixed", disabled: true }] : []),
                    ...(encodingType === "rgb" ? RGB_ORDERS : RGBW_ORDERS).map(({ order: item }) => ({
                      value: orderName(item),
                      label: orderName(item)
                    }))
                  ]}
                />
              </Field>
            )}
          </div>
          {single !== null && single.encoding.type === "channels" && (
            <ChannelColors
              colors={single.encoding.colors}
              disabled={disabled}
              error={error("colorOrder")}
              onChange={(colors) => { onChangeRoute({ ...single, encoding: { type: "channels", colors } }); }}
            />
          )}
          <div className="patch-inspector-row">
            <Field label="Gamma" error={error("gamma")}>
              <NumberField
                name="Gamma"
                value={gamma ?? 1}
                step={0.1}
                min={0.01}
                defaultValue={1}
                disabled={disabled}
                invalid={error("gamma") !== null}
                onCommit={(nextGamma) => { apply((r) => ({ ...r, gamma: nextGamma })); }}
              />
            </Field>
            <Field label="Brightness" error={error("brightness")}>
              <NumberField
                name="Brightness"
                value={brightness ?? 1}
                step={0.01}
                min={0}
                max={1}
                defaultValue={1}
                disabled={disabled}
                invalid={error("brightness") !== null}
                onCommit={(nextBrightness) => { apply((r) => ({ ...r, brightness: nextBrightness })); }}
              />
            </Field>
          </div>
          <div className={single === null ? "patch-inspector-row" : undefined}>
            {single === null && (
              <Field label={reverse === null ? "Reverse (mixed)" : "Reverse"}>
                <Toggle
                  name="Reverse"
                  checked={reverse ?? false}
                  disabled={disabled}
                  onChange={(nextReverse) => { apply((r) => ({ ...r, reverse: nextReverse })); }}
                />
              </Field>
            )}
            <Field
              label={single === null && dither === null ? "Dither (mixed)" : "Dither"}
              {...(single !== null ? { tip: "Vary each channel over frames so dim levels keep their color; for outputs that receive every frame" } : {})}
            >
              <Toggle
                name="Dither"
                checked={dither ?? false}
                disabled={disabled}
                onChange={(nextDither) => { apply((r) => ({ ...r, dither: nextDither })); }}
              />
            </Field>
          </div>
        </div>
      </div>
    </aside>
  );
}

/** The color each channel of a Channels output lights, in channel order: white for a dimmer, or the color of a single-color string. */
function ChannelColors({
  colors,
  disabled,
  error,
  onChange
}: {
  colors: string[];
  disabled: boolean;
  error: string | null;
  onChange: (colors: string[]) => void;
}) {
  return (
    <Field
      label="Channels"
      tip="The color each channel lights; white dims to the pixel's brightness, a color lights as much of it as the pixel holds"
      error={error}
    >
      <div className="patch-channel-colors">
        {colors.map((color, index) => (
          <div className="patch-channel-color" key={index}>
            <ColorPicker
              label={`Channel ${index + 1}`}
              value={color}
              commit={(next) => {
                onChange(colors.map((item, at) => at === index ? next : item));
                return Promise.resolve();
              }}
            />
            <IconButton
              icon={X}
              label={`Remove channel ${index + 1}`}
              disabled={disabled || colors.length === 1}
              onClick={() => { onChange(colors.filter((_, at) => at !== index)); }}
            />
          </div>
        ))}
        <AddRow
          label="Add channel"
          disabled={disabled || colors.length >= MAX_CHANNEL_COLORS}
          onAdd={() => { onChange([...colors, WHITE]); }}
        />
      </div>
    </Field>
  );
}
