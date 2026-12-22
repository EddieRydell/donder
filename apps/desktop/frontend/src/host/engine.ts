export class BrowserEngine {
  private worker = new Worker("/editor-worker.mjs", { type: "module" });
  private id = 0;
  private failure: string | null = null;
  private requests = new Map<number, { resolve: (value: unknown) => void; reject: (error: Error) => void }>();
  constructor() {
    this.worker.onmessage = ({ data }: MessageEvent<{ id: number; error?: string; result: unknown }>) => {
      const pending = this.requests.get(data.id);
      if (pending === undefined) return;
      this.requests.delete(data.id);
      if (data.error !== undefined) pending.reject(new Error(data.error));
      else pending.resolve(data.result);
    };
    this.worker.onerror = () => {
      this.close("Could not load the browser engine. Reload to try again.");
    };
  }
  call<T>(request: Record<string, unknown>, transfer: Transferable[] = []): Promise<T> {
    if (this.failure !== null) return Promise.reject(new Error(this.failure));
    return new Promise((resolve, reject) => {
      const id = ++this.id;
      this.requests.set(id, {
        resolve: (value) => {
          resolve(value as T);
        },
        reject
      });
      try {
        this.worker.postMessage({ ...request, id }, transfer);
      } catch (error) {
        this.requests.delete(id);
        reject(error instanceof Error ? error : new Error(String(error)));
      }
    });
  }
  close(message = "Editor closed.") {
    this.failure = message;
    this.worker.terminate();
    for (const pending of this.requests.values()) pending.reject(new Error(message));
    this.requests.clear();
  }
}
