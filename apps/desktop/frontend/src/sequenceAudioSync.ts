import type { GuiDocumentRequest } from "./types";

type Target = { key: string; request: GuiDocumentRequest };

export function sequenceAudioKey(
  epoch: string,
  source: { path: string; objectKey: string },
  audio: { resolvedPath: string; exists: boolean } | null,
  duration: number,
  frameRate: number
): string {
  return JSON.stringify([epoch, source.path, source.objectKey, audio?.resolvedPath, audio?.exists, duration, frameRate]);
}

/** Serialize transport changes. Unrelated document edits keep the same recording and playhead. */
export class SequenceAudioSync {
  private current: string | null = null;
  private latest: Target | null = null;
  private pending: Promise<void> = Promise.resolve();
  private readonly apply: (request: GuiDocumentRequest | null) => Promise<boolean>;

  constructor(apply: (request: GuiDocumentRequest | null) => Promise<boolean>) {
    this.apply = apply;
  }

  synchronize(target: Target | null, unloaded = false): Promise<void> {
    // The host unloads on show changes even if a rapid switch back prevents
    // the intervening tab's projection from reaching this component.
    if (unloaded) this.current = null;
    this.latest = target;
    const next = this.pending.then(async () => {
      if (target !== this.latest) throw new Error("Sequence changed");
      const key = target?.key ?? null;
      if (this.current !== key) {
        if (!await this.apply(target?.request ?? null)) throw new Error("Sequence revision changed");
        this.current = key;
      }
      if (target !== this.latest) throw new Error("Sequence changed");
    });
    this.pending = next.catch(() => {});
    return next;
  }
}
