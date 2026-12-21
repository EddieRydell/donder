import { commands } from "../../api";
import { runGuiEditCommand } from "../../store";
import type { GuiDocumentRequest, GuiEdit, GuiField, GuiMember, GuiSite, GuiValue } from "../../types";

export function site(member: GuiMember | null = null, field: GuiField = { type: "whole" }): GuiSite {
  return { object: null, member, field };
}
export const applyEdit = (edit: GuiEdit, origin?: GuiDocumentRequest) => runGuiEditCommand((request) => commands.applyGuiEdit(request, edit), origin);
export const put = (at: GuiSite | GuiSite[], value: GuiValue, origin?: GuiDocumentRequest) =>
  applyEdit({ type: "put", sites: Array.isArray(at) ? at : [at], value }, origin);
export const remove = (at: GuiSite | GuiSite[]) =>
  applyEdit({ type: "remove", sites: Array.isArray(at) ? at : [at] });
export const rename = (member: GuiMember | null, text: string) =>
  put(site(member, { type: "name" }), { type: "text", text });
export const describe = (member: GuiMember | null, description: string | null) =>
  put(site(member, { type: "description" }), { type: "description", description });
export const recolor = (member: GuiMember, color: string) =>
  put(site(member, { type: "color" }), { type: "color", color });
