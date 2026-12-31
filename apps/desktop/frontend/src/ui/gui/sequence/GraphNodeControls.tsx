import { CircleX, FileText, Wrench } from "lucide-react";
import { THEME_METRICS } from "../../../theme";
import type { SequenceGraphNode } from "../../../types";
import { navigateToText } from "../../../workspace/navigation";
import { useGuiHub } from "../guiHub";
import { Button } from "../../kit";
import { AudioWindow } from "./params/AudioCurveEditor";
import { TypedParamInput } from "./params/TypedParamInput";
import { LayerProperties, useSequenceEditable } from "./sequenceLayers";
import { NameField } from "./NameField";
import { DescriptionField } from "../DescriptionField";
import type { CompositionEditing } from "./composition";
import { describe, put, rename, site } from "../edits";

export function GraphNodeControls({ node, composition }: { node: SequenceGraphNode; composition: CompositionEditing }) {
  const { document, automation } = composition;
  const editable = useSequenceEditable();
  if (node.kind.type === "layer") {
    const layerId = node.kind.layerId;
    const layer = document.layers.find((item) => item.id === layerId);
    if (layer === undefined) throw new Error(`Graph layer ${layerId} was not found.`);
    return <div className="graph-node-layer-controls">
      <LayerProperties layer={layer} composition={composition} />
      <DescriptionField description={layer.description} member={{ type: "layer", id: layer.id }} disabled={!editable} onCommit={(description) =>
        describe({ type: "layer", id: layer.id }, description)} />
      <p>{composition.layerUses(layer.id)} clips</p>
    </div>;
  }
  if (node.kind.type !== "operator") return null;
  const operatorKind = node.kind;
  return <fieldset className="graph-node-parameters" disabled={!editable} aria-label="Project operator parameters">
    <NameField name={operatorKind.name} label="Name" member={{ type: "node", id: node.id }} commit={(name) => rename({ type: "node", id: node.id }, name)} />
    {operatorKind.brokenReason !== null && (
      <div className="clip-broken-notice" role="alert">
        <div className="clip-broken-header">
          <CircleX size={THEME_METRICS.iconSizeExtraSmall} aria-hidden />
          <strong>Problem in {operatorKind.operator.objectKey}</strong>
        </div>
        <p>{operatorKind.brokenReason}</p>
        <div className="clip-broken-actions">
          <Button variant="ghost" icon={Wrench} onClick={() => { useGuiHub.getState().openRepairWizard(); }}>
            Repair wizard…
          </Button>
          <Button variant="ghost" icon={FileText} onClick={() => { void navigateToText(operatorKind.operator.path, null); }}>
            Repair in text
          </Button>
        </div>
      </div>
    )}
    <AudioWindow.Provider value={composition.operatorParamControl === null ? null : undefined}>
    {operatorKind.params.map((param, index) => {
      const live = composition.operatorParamControl === null || !param.supportsAutomation ? null : composition.operatorParamControl(node.id, param.name, param.range);
      return <div key={param.name} className={`effect-param-row ${index % 2 === 0 ? "effect-param-row-even" : "effect-param-row-odd"}`}>
      <TypedParamInput param={param} commitParam={(name, value) =>
        put(site({ type: "node", id: node.id }, { type: "param", name }), { type: "param", value }).then(() => undefined)
      } curveLibrary={document.curveLibrary} gradientLibrary={document.gradientLibrary} markCollections={document.markCollections}
        automationControl={live?.control ?? null} linked={live?.linked ?? false} member={{ type: "node", id: node.id }}
        automation={automation === null ? null : { target: { type: "compositionNodeParam", nodeId: node.id, param: param.name },
          automations: automation.automations, canCreate: document.layers.length > 0 }} />
    </div>;
    })}
    </AudioWindow.Provider>
  </fieldset>;
}
