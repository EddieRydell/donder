type Commands = {
  performKey: (generation: number, code: string, down: boolean) => Promise<unknown>;
  releasePerformKeys: (generation: number) => Promise<unknown>;
};

/** Keep presses, releases and focus changes ordered across asynchronous IPC.
 * A release belongs to the performance that received the press. */
export class PerformKeys {
  private readonly held = new Map<string, number>();
  private pending = Promise.resolve();
  private readonly commands: Commands;
  private readonly report: (error: unknown) => void;

  constructor(commands: Commands, report: (error: unknown) => void) {
    this.commands = commands;
    this.report = report;
  }

  private send(operation: () => Promise<unknown>) {
    this.pending = this.pending.then(operation).then(() => undefined).catch(this.report);
  }

  press(generation: number, code: string) {
    if (this.held.get(code) === generation) return;
    this.held.set(code, generation);
    this.send(() => this.commands.performKey(generation, code, true));
  }

  release(code: string): boolean {
    const generation = this.held.get(code);
    if (generation === undefined) return false;
    this.held.delete(code);
    this.send(() => this.commands.performKey(generation, code, false));
    return true;
  }

  blur(generation: number | undefined) {
    this.held.clear();
    if (generation !== undefined) this.send(() => this.commands.releasePerformKeys(generation));
  }
}
