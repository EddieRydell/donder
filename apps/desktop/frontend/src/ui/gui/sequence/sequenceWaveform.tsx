import { convertFileSrc } from "#host";
import { useEffect, useLayoutEffect, useRef, useState } from "react";

import { commands } from "../../../api";
import { opaqueRgbBytes } from "../../../color";
import { useAppStore } from "../../../store";
import { THEME_METRICS } from "../../../theme";
import type { SequenceAudio } from "../../../types";
import { clamp } from "../shared";

export type SequenceWaveformPalette = {
  background: string;
  waveform: string;
  spectrogram: string;
  spectrogramHighlight: string;
};

type SequenceWaveformProps = {
  audio: SequenceAudio | null;
  spectrogramEnabled: boolean;
  palette: SequenceWaveformPalette;
  left: number;
  top: number;
  width: number;
  height: number;
  pxPerSecond: number;
  scrollXSeconds: number;
};

type WaveformLevel = {
  columns: number;
  peaks: Int8Array;
};

type ParsedWaveform = {
  durationSeconds: number;
  bucketsPerSecond: number;
  levels: WaveformLevel[];
};

type SpectrogramLevel = {
  columns: number;
  data: Uint8Array;
};

type ParsedSpectrogram = {
  durationSeconds: number;
  baseColsPerSecond: number;
  bins: number;
  levels: SpectrogramLevel[];
};

type CachedAudioVisualization = {
  path: string;
  durationSeconds: number;
  waveform: ParsedWaveform;
  spectrogram: ParsedSpectrogram | null;
};

const WAVEFORM_MAGIC = 0x56415744; // "DWAV" LE
const SPECTROGRAM_MAGIC = 0x43505344; // "DSPC" LE
const MAX_SPECTROGRAM_TILE_COLS = 4096;

let cachedVisualization: CachedAudioVisualization | null = null;

function parseWaveform(buffer: ArrayBuffer): ParsedWaveform {
  if (buffer.byteLength < 24) throw new Error("Waveform buffer is truncated.");
  const view = new DataView(buffer);
  const magic = view.getUint32(0, true);
  const version = view.getUint32(4, true);
  if (magic !== WAVEFORM_MAGIC || version !== 1) {
    throw new Error(`Unsupported waveform format (${magic}, v${version}).`);
  }
  const durationSeconds = view.getFloat64(8, true);
  const bucketsPerSecond = view.getUint32(16, true);
  const levelCount = view.getUint32(20, true);
  const levels: WaveformLevel[] = [];
  for (let i = 0; i < levelCount; i++) {
    const columns = view.getUint32(24 + i * 8, true);
    const byteOffset = view.getUint32(28 + i * 8, true);
    levels.push({ columns, peaks: new Int8Array(buffer, byteOffset, columns * 2) });
  }
  return { durationSeconds, bucketsPerSecond, levels };
}

function parseSpectrogram(buffer: ArrayBuffer): ParsedSpectrogram {
  if (buffer.byteLength < 28) throw new Error("Spectrogram buffer is truncated.");
  const view = new DataView(buffer);
  const magic = view.getUint32(0, true);
  const version = view.getUint32(4, true);
  if (magic !== SPECTROGRAM_MAGIC || version !== 1) {
    throw new Error(`Unsupported spectrogram format (${magic}, v${version}).`);
  }
  const durationSeconds = view.getFloat64(8, true);
  const baseColsPerSecond = view.getFloat32(16, true);
  const bins = view.getUint32(20, true);
  const levelCount = view.getUint32(24, true);
  const levels: SpectrogramLevel[] = [];
  for (let i = 0; i < levelCount; i++) {
    const columns = view.getUint32(28 + i * 8, true);
    const byteOffset = view.getUint32(32 + i * 8, true);
    levels.push({ columns, data: new Uint8Array(buffer, byteOffset, columns * bins) });
  }
  return { durationSeconds, baseColsPerSecond, bins, levels };
}

async function fetchBinaryToken(token: string, signal: AbortSignal): Promise<ArrayBuffer> {
  const response = await fetch(convertFileSrc(token, "donder-raster"), { signal });
  if (!response.ok) throw new Error(`Audio visualization fetch failed with status ${response.status}.`);
  return await response.arrayBuffer();
}

function drawWaveform2d(
  canvas: HTMLCanvasElement,
  waveform: ParsedWaveform,
  palette: SequenceWaveformPalette,
  width: number,
  height: number,
  pxPerSecond: number,
  scrollXSeconds: number
) {
  const dpr = Math.max(1, window.devicePixelRatio || 1);
  const pixelWidth = Math.max(1, Math.round(width * dpr));
  const pixelHeight = Math.max(1, Math.round(height * dpr));
  if (canvas.width !== pixelWidth || canvas.height !== pixelHeight) {
    canvas.width = pixelWidth;
    canvas.height = pixelHeight;
  }
  const ctx = canvas.getContext("2d");
  if (ctx === null) return;
  ctx.clearRect(0, 0, pixelWidth, pixelHeight);

  if (waveform.levels.length === 0 || waveform.durationSeconds <= 0 || pxPerSecond <= 0) return;

  const pxPerSecDevice = pxPerSecond * dpr;
  // Pick the coarsest mip level that still has at least ~1 bucket per device pixel.
  let levelIndex = 0;
  for (let i = 1; i < waveform.levels.length; i++) {
    const rate = waveform.bucketsPerSecond / (1 << i);
    if (rate >= pxPerSecDevice) levelIndex = i;
    else break;
  }
  const level = waveform.levels[levelIndex];
  if (level === undefined || level.columns === 0) return;

  const levelRate = waveform.bucketsPerSecond / (1 << levelIndex);
  const visibleEndPx = Math.min(
    pixelWidth,
    Math.ceil(Math.max(0, (waveform.durationSeconds - scrollXSeconds) * pxPerSecDevice))
  );
  if (visibleEndPx <= 0) return;

  const peaks = level.peaks;
  const maxCol = level.columns;
  const centerY = pixelHeight * 0.5;
  const halfHeight = Math.max(1, (pixelHeight - 2 * dpr) * 0.5);
  const minBarHeight = Math.max(1, Math.round(dpr));

  ctx.fillStyle = palette.waveform;
  ctx.beginPath();
  for (let x = 0; x < visibleEndPx; x++) {
    const t0 = scrollXSeconds + x / pxPerSecDevice;
    const t1 = scrollXSeconds + (x + 1) / pxPerSecDevice;
    const b0 = clamp(Math.floor(t0 * levelRate), 0, maxCol - 1);
    const b1 = clamp(Math.ceil(t1 * levelRate), b0 + 1, maxCol);
    let minVal = 127;
    let maxVal = -127;
    for (let b = b0; b < b1; b++) {
      const lo = peaks[b * 2] ?? 0;
      const hi = peaks[b * 2 + 1] ?? 0;
      if (lo < minVal) minVal = lo;
      if (hi > maxVal) maxVal = hi;
    }
    const yTop = centerY - (maxVal / 127) * halfHeight;
    const yBottom = centerY - (minVal / 127) * halfHeight;
    const barHeight = Math.max(minBarHeight, yBottom - yTop);
    const drawY = barHeight === minBarHeight ? Math.round(centerY - minBarHeight * 0.5) : yTop;
    ctx.rect(x, drawY, 1, barHeight);
  }
  ctx.fill();
}

const VERTEX_SHADER_SOURCE = `
attribute vec2 aPos;
uniform vec2 uXSpan;
uniform vec2 uVSpan;
varying vec2 vUv;
void main() {
  float x = mix(uXSpan.x, uXSpan.y, aPos.x);
  float y = aPos.y * 2.0 - 1.0;
  vUv = vec2(aPos.y, mix(uVSpan.x, uVSpan.y, aPos.x));
  gl_Position = vec4(x, y, 0.0, 1.0);
}
`;

const FRAGMENT_SHADER_SOURCE = `
precision mediump float;
uniform sampler2D uTex;
uniform vec3 uBgColor;
uniform vec3 uSpecColor;
uniform vec3 uHighlightColor;
uniform float uHighlightThreshold;
uniform float uHighlightPower;
uniform float uBins;
varying vec2 vUv;
void main() {
  float u = (0.5 + vUv.x * (uBins - 1.0)) / uBins;
  float intensity = texture2D(uTex, vec2(u, vUv.y)).r;
  // Guard pow(0.0, y), which is undefined in GLSL ES 1.00 (and can produce NaN on D3D11/ANGLE).
  float shaped = intensity > 0.0 ? pow(intensity, 1.08) : 0.0;
  float hiT = clamp((shaped - uHighlightThreshold) / max(0.001, 1.0 - uHighlightThreshold), 0.0, 1.0);
  float hiMix = hiT > 0.0 ? pow(hiT, uHighlightPower) : 0.0;
  vec3 base = mix(uBgColor, uSpecColor, smoothstep(0.0, 0.88, shaped));
  vec3 color = mix(base, uHighlightColor, hiMix);
  gl_FragColor = vec4(color, 1.0);
}
`;

type UploadedTile = {
  texture: WebGLTexture;
  startCol: number;
  coveredStart: number;
  coveredEnd: number;
  tileCols: number;
};

type UploadedLevel = {
  columns: number;
  tiles: UploadedTile[];
};

type SpectrogramGlState = {
  gl: WebGLRenderingContext;
  program: WebGLProgram;
  vbo: WebGLBuffer;
  aPos: number;
  uXSpan: WebGLUniformLocation | null;
  uVSpan: WebGLUniformLocation | null;
  uTex: WebGLUniformLocation | null;
  uBgColor: WebGLUniformLocation | null;
  uSpecColor: WebGLUniformLocation | null;
  uHighlightColor: WebGLUniformLocation | null;
  uHighlightThreshold: WebGLUniformLocation | null;
  uHighlightPower: WebGLUniformLocation | null;
  uBins: WebGLUniformLocation | null;
  uploadedSource: ParsedSpectrogram | null;
  levels: UploadedLevel[];
};

function compileShader(gl: WebGLRenderingContext, type: number, source: string): WebGLShader {
  const shader = gl.createShader(type);
  if (shader === null) throw new Error("Could not create WebGL shader.");
  gl.shaderSource(shader, source);
  gl.compileShader(shader);
  if (gl.getShaderParameter(shader, gl.COMPILE_STATUS) !== true) {
    const log = gl.getShaderInfoLog(shader) ?? "unknown error";
    gl.deleteShader(shader);
    throw new Error(`WebGL shader compilation failed: ${log}`);
  }
  return shader;
}

function createSpectrogramGl(canvas: HTMLCanvasElement, background: string): SpectrogramGlState | null {
  const gl = canvas.getContext("webgl", {
    alpha: false,
    antialias: false,
    depth: false,
    stencil: false,
    preserveDrawingBuffer: false
  });
  if (gl === null) {
    console.error("WebGL context unavailable for spectrogram rendering.");
    return null;
  }
  const bg = opaqueRgbBytes(background);
  gl.clearColor(bg[0] / 255, bg[1] / 255, bg[2] / 255, 1);
  gl.clear(gl.COLOR_BUFFER_BIT);
  const vs = compileShader(gl, gl.VERTEX_SHADER, VERTEX_SHADER_SOURCE);
  const fs = compileShader(gl, gl.FRAGMENT_SHADER, FRAGMENT_SHADER_SOURCE);
  const program = gl.createProgram();
  gl.attachShader(program, vs);
  gl.attachShader(program, fs);
  gl.linkProgram(program);
  gl.deleteShader(vs);
  gl.deleteShader(fs);
  if (gl.getProgramParameter(program, gl.LINK_STATUS) !== true) {
    const log = gl.getProgramInfoLog(program) ?? "unknown error";
    gl.deleteProgram(program);
    console.error(`WebGL program link failed: ${log}`);
    return null;
  }
  const vbo = gl.createBuffer();
  gl.bindBuffer(gl.ARRAY_BUFFER, vbo);
  gl.bufferData(
    gl.ARRAY_BUFFER,
    new Float32Array([0, 0, 1, 0, 0, 1, 1, 1]),
    gl.STATIC_DRAW
  );

  return {
    gl,
    program,
    vbo,
    aPos: gl.getAttribLocation(program, "aPos"),
    uXSpan: gl.getUniformLocation(program, "uXSpan"),
    uVSpan: gl.getUniformLocation(program, "uVSpan"),
    uTex: gl.getUniformLocation(program, "uTex"),
    uBgColor: gl.getUniformLocation(program, "uBgColor"),
    uSpecColor: gl.getUniformLocation(program, "uSpecColor"),
    uHighlightColor: gl.getUniformLocation(program, "uHighlightColor"),
    uHighlightThreshold: gl.getUniformLocation(program, "uHighlightThreshold"),
    uHighlightPower: gl.getUniformLocation(program, "uHighlightPower"),
    uBins: gl.getUniformLocation(program, "uBins"),
    uploadedSource: null,
    levels: []
  };
}

function clearUploadedLevels(state: SpectrogramGlState) {
  for (const level of state.levels) {
    for (const tile of level.tiles) {
      state.gl.deleteTexture(tile.texture);
    }
  }
  state.levels = [];
  state.uploadedSource = null;
}

function disposeSpectrogramGl(state: SpectrogramGlState) {
  clearUploadedLevels(state);
  state.gl.deleteBuffer(state.vbo);
  state.gl.deleteProgram(state.program);
}

function ensureUploadedSpectrogram(state: SpectrogramGlState, spectrogram: ParsedSpectrogram) {
  if (state.uploadedSource === spectrogram) return;
  clearUploadedLevels(state);

  const { gl } = state;
  const maxTexSize = gl.getParameter(gl.MAX_TEXTURE_SIZE) as number;
  const maxTileCols = Math.min(MAX_SPECTROGRAM_TILE_COLS, Math.max(256, maxTexSize));
  const tileStride = maxTileCols - 1;
  const bins = spectrogram.bins;

  gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);

  const uploadedLevels: UploadedLevel[] = [];
  for (const level of spectrogram.levels) {
    const tiles: UploadedTile[] = [];
    if (level.columns > 0 && bins > 0) {
      let startCol = 0;
      while (startCol < level.columns) {
        const tileCols = Math.min(maxTileCols, level.columns - startCol);
        const endCol = startCol + tileCols;
        const texture = gl.createTexture();
        gl.bindTexture(gl.TEXTURE_2D, texture);
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
        // Zero-copy subarray upload: column-major [col][bin] maps directly to width=bins, height=tileCols.
        const slice = level.data.subarray(startCol * bins, endCol * bins);
        gl.texImage2D(gl.TEXTURE_2D, 0, gl.LUMINANCE, bins, tileCols, 0, gl.LUMINANCE, gl.UNSIGNED_BYTE, slice);
        // Join adjacent tiles at the exact center of the shared overlap column (startCol + 0.5)
        // so WebGL linear filtering is bit-for-bit continuous across tile boundaries.
        const coveredStart = startCol === 0 ? 0 : startCol + 0.5;
        const coveredEnd = endCol < level.columns ? startCol + tileStride + 0.5 : endCol;
        tiles.push({ texture, startCol, coveredStart, coveredEnd, tileCols });
        if (endCol >= level.columns) break;
        startCol += tileStride;
      }
    }
    uploadedLevels.push({ columns: level.columns, tiles });
  }

  state.levels = uploadedLevels;
  state.uploadedSource = spectrogram;
}

function drawSpectrogramGl(
  canvas: HTMLCanvasElement,
  state: SpectrogramGlState,
  spectrogram: ParsedSpectrogram,
  palette: SequenceWaveformPalette,
  width: number,
  height: number,
  pxPerSecond: number,
  scrollXSeconds: number
) {
  const { gl } = state;
  const dpr = Math.max(1, window.devicePixelRatio || 1);
  const pixelWidth = Math.max(1, Math.round(width * dpr));
  const pixelHeight = Math.max(1, Math.round(height * dpr));
  if (canvas.width !== pixelWidth || canvas.height !== pixelHeight) {
    canvas.width = pixelWidth;
    canvas.height = pixelHeight;
  }

  const bg = opaqueRgbBytes(palette.background);
  const spec = opaqueRgbBytes(palette.spectrogram);
  const hi = opaqueRgbBytes(palette.spectrogramHighlight);

  gl.viewport(0, 0, pixelWidth, pixelHeight);
  gl.clearColor(bg[0] / 255, bg[1] / 255, bg[2] / 255, 1);
  gl.clear(gl.COLOR_BUFFER_BIT);

  if (spectrogram.levels.length === 0 || spectrogram.durationSeconds <= 0 || pxPerSecond <= 0 || width <= 0) {
    return;
  }

  ensureUploadedSpectrogram(state, spectrogram);

  // Choose coarsest max-pooled mip level that keeps >= ~0.75 cols per CSS pixel so transients stay sharp.
  let levelIndex = 0;
  for (let i = 1; i < state.levels.length; i++) {
    const rate = spectrogram.baseColsPerSecond / (1 << i);
    if (rate >= pxPerSecond * 0.75) levelIndex = i;
    else break;
  }
  const level = state.levels[levelIndex];
  if (level === undefined || level.tiles.length === 0) return;

  const levelRate = spectrogram.baseColsPerSecond / (1 << levelIndex);
  const viewDuration = width / pxPerSecond;
  const visStartCol = scrollXSeconds * levelRate;
  const visEndCol = (scrollXSeconds + viewDuration) * levelRate;
  const visSpanCols = visEndCol - visStartCol;
  if (visSpanCols <= 0) return;

  gl.useProgram(state.program);
  gl.bindBuffer(gl.ARRAY_BUFFER, state.vbo);
  gl.enableVertexAttribArray(state.aPos);
  gl.vertexAttribPointer(state.aPos, 2, gl.FLOAT, false, 0, 0);

  gl.activeTexture(gl.TEXTURE0);
  gl.uniform1i(state.uTex, 0);
  gl.uniform3f(state.uBgColor, bg[0] / 255, bg[1] / 255, bg[2] / 255);
  gl.uniform3f(state.uSpecColor, spec[0] / 255, spec[1] / 255, spec[2] / 255);
  gl.uniform3f(state.uHighlightColor, hi[0] / 255, hi[1] / 255, hi[2] / 255);
  gl.uniform1f(state.uHighlightThreshold, THEME_METRICS.spectrogramHighlightThreshold);
  gl.uniform1f(state.uHighlightPower, THEME_METRICS.spectrogramHighlightPower);
  gl.uniform1f(state.uBins, spectrogram.bins);

  for (const tile of level.tiles) {
    const drawStart = Math.max(visStartCol, tile.coveredStart);
    const drawEnd = Math.min(visEndCol, tile.coveredEnd);
    if (drawEnd <= drawStart) continue;

    const x0 = ((drawStart - visStartCol) / visSpanCols) * 2 - 1;
    const x1 = ((drawEnd - visStartCol) / visSpanCols) * 2 - 1;
    const v0 = (drawStart - tile.startCol) / tile.tileCols;
    const v1 = (drawEnd - tile.startCol) / tile.tileCols;

    gl.bindTexture(gl.TEXTURE_2D, tile.texture);
    gl.uniform2f(state.uXSpan, x0, x1);
    gl.uniform2f(state.uVSpan, v0, v1);
    gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
  }
}

export function SequenceWaveform({
  audio,
  spectrogramEnabled,
  palette,
  left,
  top,
  width,
  height,
  pxPerSecond,
  scrollXSeconds
}: SequenceWaveformProps) {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const glRef = useRef<SpectrogramGlState | null>(null);
  const hasRequest = useAppStore((store) => store.guiRequest !== null);
  const [data, setData] = useState<CachedAudioVisualization | null>(null);
  const path = audio?.exists === true ? audio.resolvedPath : null;
  const cached = path !== null && cachedVisualization?.path === path ? cachedVisualization : null;
  const activeData = data?.path === path ? data : cached;

  useEffect(() => {
    if (path === null || !hasRequest) return;

    const existing = cachedVisualization?.path === path ? cachedVisualization : null;
    if (existing !== null && (!spectrogramEnabled || existing.spectrogram !== null)) return;

    const request = useAppStore.getState().guiRequest;
    if (request === null) return;

    const controller = new AbortController();
    const isAborted = () => controller.signal.aborted;

    void (async () => {
      const response = await commands.getSequenceAudioVisualization(request, spectrogramEnabled);
      if (isAborted()) return;

      const waveformPromise =
        existing !== null
          ? Promise.resolve(existing.waveform)
          : fetchBinaryToken(response.waveformToken, controller.signal).then(parseWaveform);

      const spectrogramPromise =
        !spectrogramEnabled || response.spectrogramToken === null
          ? Promise.resolve(existing?.spectrogram ?? null)
          : fetchBinaryToken(response.spectrogramToken, controller.signal).then(parseSpectrogram);

      const [waveform, spectrogram] = await Promise.all([waveformPromise, spectrogramPromise]);
      if (isAborted()) return;

      const next: CachedAudioVisualization = {
        path,
        durationSeconds: response.durationSeconds,
        waveform,
        spectrogram
      };
      cachedVisualization = next;
      setData(next);
    })().catch((error: unknown) => {
      if (!isAborted()) console.error("Sequence audio visualization failed", error);
    });

    return () => {
      controller.abort();
    };
  }, [hasRequest, path, spectrogramEnabled]);

  const mounted = path !== null && width > 0 && height > 0;

  useLayoutEffect(() => {
    if (!spectrogramEnabled || !mounted) {
      if (glRef.current !== null) {
        disposeSpectrogramGl(glRef.current);
        glRef.current = null;
      }
      return;
    }
    const canvas = canvasRef.current;
    if (canvas === null) return;
    const state = createSpectrogramGl(canvas, palette.background);
    glRef.current = state;
    return () => {
      if (glRef.current !== null) {
        disposeSpectrogramGl(glRef.current);
        glRef.current = null;
      }
    };
  }, [mounted, palette.background, spectrogramEnabled]);

  useLayoutEffect(() => {
    const canvas = canvasRef.current;
    if (!mounted || canvas === null || activeData === null) return;

    if (spectrogramEnabled) {
      if (activeData.spectrogram !== null && glRef.current !== null) {
        drawSpectrogramGl(canvas, glRef.current, activeData.spectrogram, palette, width, height, pxPerSecond, scrollXSeconds);
      }
    } else {
      drawWaveform2d(canvas, activeData.waveform, palette, width, height, pxPerSecond, scrollXSeconds);
    }
  }, [activeData, height, mounted, palette, pxPerSecond, scrollXSeconds, spectrogramEnabled, width]);

  if (!mounted) return null;

  return (
    <div
      className={`sequence-audio-visualization${spectrogramEnabled ? " is-spectrogram" : ""}`}
      style={{ left, top, width, height }}
      aria-hidden="true"
    >
      <canvas key={spectrogramEnabled ? "spectrogram" : "waveform"} ref={canvasRef} />
    </div>
  );
}
