import { normalizeHexColor, opaqueRgbBytes } from "./color";
import { THEME_COLORS, THEME_METRICS } from "./theme";
import type { AppSettings, PreviewAppearance } from "./types";

export const PREVIEW_APPEARANCE: PreviewAppearance = {
  backgroundRgb: opaqueRgbBytes(THEME_COLORS.previewBackground),
  unlitRgb: opaqueRgbBytes(THEME_COLORS.previewUnlit),
  windowWidth: THEME_METRICS.previewWindowWidth,
  windowHeight: THEME_METRICS.previewWindowHeight,
  windowMinWidth: THEME_METRICS.previewWindowMinWidth,
  windowMinHeight: THEME_METRICS.previewWindowMinHeight,
  canvasFillRatio: THEME_METRICS.previewCanvasFillRatio,
  minimumRadiusPixels: THEME_METRICS.previewMinimumRadiusPixels
};

/** Builds the preview renderer appearance from saved settings, falling back to theme defaults. */
export function previewAppearance(settings?: Pick<AppSettings, "preview"> | null): PreviewAppearance {
  const preview = settings?.preview;
  if (preview === undefined) return PREVIEW_APPEARANCE;
  const background = normalizeHexColor(preview.backgroundColor) ?? THEME_COLORS.previewBackground;
  const unlit = normalizeHexColor(preview.unlitColor) ?? THEME_COLORS.previewUnlit;
  const minimumRadiusPixels = Number.isFinite(preview.minimumRadiusPixels)
    ? Math.max(1, Math.min(12, preview.minimumRadiusPixels))
    : THEME_METRICS.previewMinimumRadiusPixels;
  return {
    ...PREVIEW_APPEARANCE,
    backgroundRgb: opaqueRgbBytes(background),
    unlitRgb: opaqueRgbBytes(unlit),
    minimumRadiusPixels
  };
}
