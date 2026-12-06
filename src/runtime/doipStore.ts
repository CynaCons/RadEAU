/**
 * DoIP page state (VU-034): the connection's status, the request history
 * and the diagnostic database panel. Everything goes through the same
 * methods as automation (`doipCall`), so a request an agent sends over MCP
 * reaches the history the same way as one sent from the page: each ended
 * request logs a `request` event, the store pages `doip_events` for them and
 * reads the record with `uds_result`.
 */

import {
  diagDbImport,
  diagDbStatus,
  diagServices,
  doipCall,
  isDesktop,
  pickDiagDbFile,
  type DiagDbStatus,
  type DiagServiceRow,
} from "./desktop";
import {
  connectParams,
  mergeHistory,
  parseRequestHex,
  type ConnectForm,
  type DoipConnStatus,
  type DoipStatusAll,
  type UdsRecord,
} from "./doipDisplay";
import type { ExternalStore } from "./useStoreSelector";

/** The page drives one connection; agents may open others by name. */
export const PAGE_CONN = "default";
export const DOIP_POLL_MS = 1000;
/** `uds_result` long poll, under radeau-mcp's own 30 s limit (DG-016). */
const RESULT_WAIT_MS = 25_000;

export interface DoipState {
  readonly status: DoipConnStatus | null;
  readonly statusError: string | null;
  readonly busy: "connect" | "disconnect" | null;
  readonly connectError: string | null;
  /** TesterPresent, Silent or recovery arm refused. */
  readonly superviseError: string | null;
  readonly history: readonly UdsRecord[];
  readonly sending: boolean;
  readonly sendError: string | null;
  readonly db: DiagDbStatus | null;
  readonly dbBusy: boolean;
  readonly dbError: string | null;
  readonly services: readonly DiagServiceRow[];
  readonly servicesTotal: number;
}

const INITIAL: DoipState = {
  status: null,
  statusError: null,
  busy: null,
  connectError: null,
  superviseError: null,
  history: [],
  sending: false,
  sendError: null,
  db: null,
  dbBusy: false,
  dbError: null,
  services: [],
  servicesTotal: 0,
};

function errorText(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

export class DoipStore implements ExternalStore<DoipState> {
  private state: DoipState = INITIAL;
  private listeners = new Set<() => void>();
  /** Event cursor per connection name. */
  private cursors = new Map<string, number>();
  private polling = false;

  subscribe = (cb: () => void): (() => void) => {
    this.listeners.add(cb);
    return () => this.listeners.delete(cb);
  };

  getSnapshot = (): DoipState => this.state;

  private set(patch: Partial<DoipState>): void {
    this.state = { ...this.state, ...patch };
    for (const cb of this.listeners) cb();
  }

  private addRecords(records: readonly UdsRecord[]): void {
    if (records.length === 0) return;
    this.set({ history: mergeHistory(this.state.history, records) });
  }

  /** One poll: status of every connection, then new ended requests. */
  async refresh(): Promise<void> {
    if (!isDesktop() || this.polling) return;
    this.polling = true;
    try {
      const all = await doipCall<DoipStatusAll>("doip_status", {});
      const mine = all.connections.find((c) => c.conn === PAGE_CONN) ?? all.connections[0] ?? null;
      this.set({ status: mine, statusError: null });
      for (const c of all.connections) await this.pullRequests(c.conn);
    } catch (e) {
      this.set({ statusError: errorText(e) });
    } finally {
      this.polling = false;
    }
  }

  /** Ended requests of one connection since the last poll, page or agent. */
  private async pullRequests(conn: string): Promise<void> {
    const after = this.cursors.get(conn) ?? 0;
    const page = await doipCall<{
      events: readonly { requestId?: number }[];
      nextSeq: number;
    }>("doip_events", { conn, afterSeq: after, kinds: ["request"], limit: 200 });
    this.cursors.set(conn, page.nextSeq);
    const ids = page.events.map((e) => e.requestId).filter((id): id is number => id !== undefined);
    const known = new Set(this.state.history.filter((r) => r.state === "done").map((r) => r.id));
    const records: UdsRecord[] = [];
    for (const id of ids) {
      if (known.has(id)) continue;
      try {
        records.push(await doipCall<UdsRecord>("uds_result", { id, waitMs: 0 }));
      } catch {
        // Ids are kept for the last 2000 ended requests: an older one is gone.
      }
    }
    this.addRecords(records);
  }

  async connect(form: ConnectForm): Promise<void> {
    const parsed = connectParams(form);
    if (!parsed.ok) {
      this.set({ connectError: parsed.error });
      return;
    }
    this.set({ busy: "connect", connectError: null });
    try {
      const status = await doipCall<DoipConnStatus>("doip_connect", { conn: PAGE_CONN, ...parsed.params });
      this.set({ status, connectError: status.state === "failed" ? (status.lastError ?? "connection failed") : null });
    } catch (e) {
      this.set({ connectError: errorText(e) });
    } finally {
      this.set({ busy: null });
    }
  }

  async disconnect(): Promise<void> {
    const conn = this.state.status?.conn ?? PAGE_CONN;
    this.set({ busy: "disconnect", connectError: null });
    try {
      const status = await doipCall<DoipConnStatus>("doip_disconnect", { conn });
      this.set({ status });
    } catch (e) {
      this.set({ connectError: errorText(e) });
    } finally {
      this.set({ busy: null });
    }
  }

  /**
   * Sends one request and follows it to its end: `uds_request` returns
   * after 20 s at most, then `uds_result` long-polls (DG-016), so a long
   * 0x78 chain stays in the history as `waiting` until it ends.
   */
  async send(input: string, target: string, addressing: "physical" | "functional"): Promise<void> {
    const parsed = parseRequestHex(input);
    if (!parsed.ok) {
      this.set({ sendError: parsed.error });
      return;
    }
    const conn = this.state.status?.conn ?? PAGE_CONN;
    this.set({ sending: true, sendError: null });
    try {
      const params: Record<string, unknown> = { conn, hex: parsed.hex, addressing, wait: true };
      if (addressing === "physical" && target !== "") params["target"] = target;
      let rec = await doipCall<UdsRecord>("uds_request", params);
      this.addRecords([rec]);
      while (rec.state !== "done") {
        rec = await doipCall<UdsRecord>("uds_result", { id: rec.id, waitMs: RESULT_WAIT_MS });
        this.addRecords([rec]);
      }
    } catch (e) {
      this.set({ sendError: errorText(e) });
    } finally {
      this.set({ sending: false });
    }
  }

  async cancel(id: number): Promise<void> {
    try {
      this.addRecords([await doipCall<UdsRecord>("uds_cancel", { id })]);
    } catch (e) {
      this.set({ sendError: errorText(e) });
    }
  }

  /** Replaces the strip's status with what a call returned, or reads it again. */
  private async after(call: Promise<unknown>): Promise<void> {
    this.set({ superviseError: null });
    try {
      await call;
    } catch (e) {
      this.set({ superviseError: errorText(e) });
    }
    await this.refresh();
  }

  /** DG-020: functional (fixed cadence) or physical TesterPresent; off means off (DG-021). */
  setTesterPresent(opts: { enabled: boolean; periodMs: number; addressing: "functional" | "physical"; target?: string | undefined }): Promise<void> {
    const params: Record<string, unknown> = {
      conn: this.state.status?.conn ?? PAGE_CONN,
      enabled: opts.enabled,
      periodMs: opts.periodMs,
      addressing: opts.addressing,
      suppressResponse: true,
    };
    if (opts.addressing === "physical" && opts.target) params["target"] = opts.target;
    return this.after(doipCall("doip_tester_present", params));
  }

  /** DG-022: nothing written but alive-check answers and the requests sent. */
  setSilent(silent: boolean): Promise<void> {
    return this.after(doipCall("doip_silent", { conn: this.state.status?.conn ?? PAGE_CONN, silent }));
  }

  /** DG-030: probe a target until its first positive answer. */
  armRecovery(target: string, probe: string): Promise<void> {
    const parsed = parseRequestHex(probe);
    if (!parsed.ok) {
      this.set({ superviseError: `probe: ${parsed.error}` });
      return Promise.resolve();
    }
    return this.after(
      doipCall("doip_recovery_arm", { conn: this.state.status?.conn ?? PAGE_CONN, target, probe: parsed.hex }),
    );
  }

  clearHistory(): void {
    this.set({ history: [] });
  }

  // -- database panel ------------------------------------------------------

  async refreshDb(): Promise<void> {
    if (!isDesktop()) return;
    try {
      this.set({ db: await diagDbStatus() });
    } catch (e) {
      this.set({ dbError: errorText(e) });
    }
  }

  async importDb(): Promise<void> {
    this.set({ dbError: null });
    let path: string | null;
    try {
      path = await pickDiagDbFile();
    } catch (e) {
      this.set({ dbError: errorText(e) });
      return;
    }
    if (path === null) return;
    this.set({ dbBusy: true });
    try {
      await diagDbImport(path);
    } catch (e) {
      this.set({ dbError: errorText(e) });
    } finally {
      this.set({ dbBusy: false });
    }
    await this.refreshDb();
    await this.search("");
  }

  async search(query: string): Promise<void> {
    if (!this.state.db?.loaded) {
      this.set({ services: [], servicesTotal: 0 });
      return;
    }
    try {
      const q = query.trim();
      const res = await diagServices(q === "" ? { limit: 50 } : { query: q, limit: 50 });
      this.set({ services: res.services, servicesTotal: res.total ?? res.services.length, dbError: null });
    } catch (e) {
      this.set({ dbError: errorText(e) });
    }
  }

  resetForTest(): void {
    this.state = INITIAL;
    this.cursors.clear();
    this.polling = false;
  }
}

export const doipStore = new DoipStore();
