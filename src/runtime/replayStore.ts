/**
 * Replay transport store (CP-020..022 / VU-028): owns the opened replay file
 * metadata and latest replay:position event for the shell time bar.
 */

import {
  onReplayClosed,
  onReplayPosition,
  onReplayOpened,
  onReplaySeek,
  onTraceCleared,
  replayClose,
  replayOpen,
  replayPause,
  replayPlay,
  replaySeek,
  replaySetSpeed,
  replayStep,
  type ReplayInfo,
  type ReplayPosition,
  type ReplaySpeed,
} from "./desktop";
import { sessionStore } from "./sessionStore";
import { traceStore } from "./traceStore";

export interface ReplaySnapshot {
  readonly info: ReplayInfo | null;
  readonly position: ReplayPosition | null;
  readonly opening: boolean;
  readonly error: string | null;
}

function errMessage(err: unknown): string {
  if (err instanceof Error) return err.message;
  if (typeof err === "string") return err;
  return String(err);
}

export class ReplayStore {
  private info: ReplayInfo | null = null;
  private position: ReplayPosition | null = null;
  private opening = false;
  private error: string | null = null;
  private listeners = new Set<() => void>();
  private snapshot: ReplaySnapshot;

  constructor() {
    this.snapshot = this.buildSnapshot();
    onReplayPosition((position) => {
      this.position = position;
      this.error = null;
      this.publish();
    });
    onReplaySeek(() => {
      traceStore.clear();
    });
    // AU-023: trace_clear from automation empties the rows the same way.
    onTraceCleared(() => {
      traceStore.clear();
    });
    onReplayOpened((info) => {
      this.applyOpenedInfo(info);
      // AU-003: replay_open from automation selects the same pcap source as local open().
      sessionStore.setPcapSource(info.path, "realtime");
    });
    // CP-044: replay_close (this window or an agent) drops the file everywhere.
    onReplayClosed(() => this.applyClosed());
  }

  subscribe = (cb: () => void): (() => void) => {
    this.listeners.add(cb);
    return () => this.listeners.delete(cb);
  };

  getSnapshot = (): ReplaySnapshot => this.snapshot;

  /** CP-020: prepare/open a pcap replay and configure it as the session source. */
  async open(path: string): Promise<ReplayInfo> {
    this.opening = true;
    this.error = null;
    this.publish();
    try {
      const info = await replayOpen(path);
      this.applyOpenedInfo(info);
      // A replay opens at 1x; the time bar changes the speed (CP-021).
      sessionStore.setPcapSource(path, "realtime");
      this.publish();
      return info;
    } catch (err) {
      this.error = errMessage(err);
      this.publish();
      throw err;
    } finally {
      this.opening = false;
      this.publish();
    }
  }

  /**
   * CP-044: closes the opened file. A running replay is stopped first, the
   * capture source goes back to the one used before the file, and the Trace
   * leaves file mode. A capture from another source keeps running.
   */
  async close(): Promise<void> {
    const session = sessionStore.getSnapshot();
    if (session.running && session.sourceKind === "pcap") await sessionStore.stop();
    try {
      await replayClose();
    } catch (err) {
      this.error = errMessage(err);
    }
    this.applyClosed();
  }

  /** Play: starts the replay session when none runs (it starts playing), else resumes. */
  play(): Promise<void> {
    if (!sessionStore.getSnapshot().running) return this.run(() => sessionStore.start());
    return this.run(replayPlay);
  }

  pause(): Promise<void> {
    return this.run(replayPause);
  }

  step(): Promise<void> {
    return this.run(replayStep);
  }

  seek(tNs: number): Promise<void> {
    return this.run(() => replaySeek(tNs));
  }

  setSpeed(speed: ReplaySpeed): Promise<void> {
    return this.run(() => replaySetSpeed(speed));
  }

  /** Transport commands never reject to the caller: failures surface as `error`. */
  private async run(command: () => Promise<void>): Promise<void> {
    try {
      await command();
    } catch (err) {
      this.error = errMessage(err);
      this.publish();
    }
  }

  private applyClosed(): void {
    this.info = null;
    this.position = null;
    this.opening = false;
    sessionStore.leaveFileSource();
    this.publish();
  }

  private applyOpenedInfo(info: ReplayInfo): void {
    this.info = info;
    this.position = {
      state: "paused",
      tNs: 0,
      frame: 0,
      frames: info.frames,
      durationNs: info.durationNs,
      speed: 1,
    };
    this.error = null;
    this.publish();
  }

  private buildSnapshot(): ReplaySnapshot {
    return {
      info: this.info,
      position: this.position,
      opening: this.opening,
      error: this.error,
    };
  }

  private publish(): void {
    this.snapshot = this.buildSnapshot();
    for (const cb of this.listeners) cb();
  }
}

/** Application-wide replay singleton. */
export const replayStore = new ReplayStore();

if (import.meta.env.DEV) {
  // E2E/perf harness handle (the Recorder's Browse opens a native dialog).
  (globalThis as { __radeauReplay?: ReplayStore }).__radeauReplay = replayStore;
}
