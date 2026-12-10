/**
 * Soak verdict math (PF-006, PF-007): profiles, gate thresholds, the
 * least-squares slope of resident memory and JS heap after the warm-up, and
 * the pass/fail verdict. Pure: no processes, no clock, no files, so the
 * vitest suite (scripts/soak-verdict.test.mjs) can pin every gate.
 *
 * Units: MB = 2^20 bytes. Sample times `tS` are seconds since the capture
 * started. Slopes are MB per minute (PF-006) or MB per hour (PF-007).
 */

const MB = 1024 * 1024;

/** PF-006 profiles: planned duration, warm-up and sampling period. */
export const PROFILES = Object.freeze({
  smoke: Object.freeze({ durationS: 10 * 60, warmupS: 30, intervalS: 5 }),
  hour: Object.freeze({ durationS: 60 * 60, warmupS: 30, intervalS: 5 }),
  overnight: Object.freeze({ durationS: 8 * 60 * 60, warmupS: 30, intervalS: 5 }),
});

/** `night` is accepted as a shorter name for `overnight`. */
export function resolveProfile(name) {
  const key = name === "night" ? "overnight" : name;
  const profile = PROFILES[key];
  if (!profile) {
    throw new Error(`unknown profile "${name}" (smoke, hour, overnight)`);
  }
  return { name: key, ...profile };
}

/**
 * Gate thresholds. PF-006: SRS_streaming §8 (80 MB/min resident, 40 MB/min
 * heap after a 30 s warm-up). PF-007: the overnight release gate, slope over
 * the last 7 h of 8 (the last 7/8 of any run) — 5 MB/h headless, 20 MB/h app.
 */
export const GATES = Object.freeze({
  residentMbPerMin: 80,
  heapMbPerMin: 40,
  releaseMbPerHour: Object.freeze({ headless: 5, app: 20 }),
  releaseWindowFraction: 7 / 8,
});

/** Ordinary least squares of ys on xs: slope, intercept, r², n. */
export function linearFit(xs, ys) {
  const n = Math.min(xs.length, ys.length);
  if (n < 2) return { slope: Number.NaN, intercept: Number.NaN, r2: Number.NaN, n };
  let sx = 0;
  let sy = 0;
  for (let i = 0; i < n; i += 1) {
    sx += xs[i];
    sy += ys[i];
  }
  const mx = sx / n;
  const my = sy / n;
  let sxx = 0;
  let sxy = 0;
  let syy = 0;
  for (let i = 0; i < n; i += 1) {
    const dx = xs[i] - mx;
    const dy = ys[i] - my;
    sxx += dx * dx;
    sxy += dx * dy;
    syy += dy * dy;
  }
  if (sxx === 0) return { slope: Number.NaN, intercept: Number.NaN, r2: Number.NaN, n };
  const slope = sxy / sxx;
  const r2 = syy === 0 ? 1 : (sxy * sxy) / (sxx * syy);
  return { slope, intercept: my - slope * mx, r2, n };
}

/**
 * Slope of `field` (bytes) over samples with `fromS <= tS`, in MB per
 * `perS` seconds (60 → MB/min, 3600 → MB/h). Samples where the field is
 * not a finite number are skipped.
 */
export function slopeOf(samples, field, fromS, perS) {
  const xs = [];
  const ys = [];
  for (const s of samples) {
    const v = s[field];
    if (s.tS >= fromS && typeof v === "number" && Number.isFinite(v)) {
      xs.push(s.tS);
      ys.push(v / MB);
    }
  }
  const fit = linearFit(xs, ys);
  return { ...fit, slope: fit.slope * perS, fromS };
}

/**
 * PF-006 progress assertion: the frame count rises at every sample after
 * the warm-up. Returns the samples where it did not.
 */
export function progressStalls(samples, warmupS) {
  const stalls = [];
  let prev = null;
  for (const s of samples) {
    if (s.tS < warmupS) continue;
    if (prev !== null && !(s.frames > prev.frames)) {
      stalls.push({ tS: s.tS, frames: s.frames, previous: prev.frames });
    }
    prev = s;
  }
  return stalls;
}

/**
 * The verdict for one run.
 *
 * @param samples  [{tS, rssBytes, heapBytes?, frames}] in time order
 * @param opts     {target: "headless" | "app", profile: resolveProfile(),
 *                  plannedS?: planned duration (default the profile's),
 *                  exited?: a process ended early (string), enforceRelease?}
 * @returns {pass, gates: [{id, gate, value, limit, unit, pass, enforced, note}]}
 *
 * The PF-007 release slope is enforced for the overnight profile (or when
 * `enforceRelease` is set) and reported as advisory otherwise: an hour is
 * not the gate's window, but its number is still evidence.
 */
export function evaluate(samples, opts) {
  const { target, profile } = opts;
  const plannedS = opts.plannedS ?? profile.durationS;
  const warmupS = profile.warmupS;
  const gates = [];
  const post = samples.filter((s) => s.tS >= warmupS);
  const lastT = samples.length ? samples[samples.length - 1].tS : 0;

  // The run covered its planned duration with every process alive.
  const covered = lastT >= plannedS - 2 * profile.intervalS;
  gates.push({
    id: "PF-006",
    gate: "run completed",
    value: Math.round(lastT),
    limit: plannedS,
    unit: "s",
    pass: covered && !opts.exited,
    enforced: true,
    note: opts.exited ? `process exited: ${opts.exited}` : covered ? "" : "stopped before the planned end",
  });

  const minSamples = 3;
  const stalls = progressStalls(samples, warmupS);
  gates.push({
    id: "PF-006",
    gate: "frame count rises at every sample",
    value: stalls.length,
    limit: 0,
    unit: "stalled samples",
    pass: post.length >= minSamples && stalls.length === 0,
    enforced: true,
    note:
      post.length < minSamples
        ? `only ${post.length} samples after the warm-up`
        : stalls.length
          ? `first stall at ${stalls[0].tS} s (${stalls[0].previous} -> ${stalls[0].frames})`
          : "",
  });

  const rss = slopeOf(samples, "rssBytes", warmupS, 60);
  gates.push({
    id: "PF-006",
    gate: "resident memory slope after warm-up",
    value: rss.slope,
    limit: GATES.residentMbPerMin,
    unit: "MB/min",
    pass: Number.isFinite(rss.slope) && rss.slope <= GATES.residentMbPerMin,
    enforced: true,
    note: `n=${rss.n}, r2=${fmt(rss.r2)}`,
  });

  const heap = slopeOf(samples, "heapBytes", warmupS, 60);
  if (heap.n >= minSamples) {
    gates.push({
      id: "PF-006",
      gate: "JS heap slope after warm-up",
      value: heap.slope,
      limit: GATES.heapMbPerMin,
      unit: "MB/min",
      pass: Number.isFinite(heap.slope) && heap.slope <= GATES.heapMbPerMin,
      enforced: true,
      note: `n=${heap.n}, r2=${fmt(heap.r2)}`,
    });
  } else if (target === "app") {
    gates.push({
      id: "PF-006",
      gate: "JS heap slope after warm-up",
      value: null,
      limit: GATES.heapMbPerMin,
      unit: "MB/min",
      pass: true,
      enforced: false,
      note: "the WebView reports no JS heap (performance.memory is Chromium-only); not measured",
    });
  }

  const releaseFromS = plannedS * (1 - GATES.releaseWindowFraction);
  const release = slopeOf(samples, "rssBytes", Math.max(releaseFromS, warmupS), 3600);
  const releaseLimit = GATES.releaseMbPerHour[target];
  const enforced = profile.name === "overnight" || opts.enforceRelease === true;
  gates.push({
    id: "PF-007",
    gate: `resident memory slope over the last 7/8 (from ${Math.round(release.fromS)} s)`,
    value: release.slope,
    limit: releaseLimit,
    unit: "MB/h",
    pass: Number.isFinite(release.slope) && release.slope <= releaseLimit,
    enforced,
    note: `n=${release.n}, r2=${fmt(release.r2)}${enforced ? "" : "; advisory outside the overnight profile"}`,
  });

  const pass = gates.every((g) => !g.enforced || g.pass);
  return { pass, gates };
}

function fmt(v) {
  return Number.isFinite(v) ? v.toFixed(3) : "n/a";
}

/** Samples as CSV (header from the first sample's keys plus any later ones). */
export function toCsv(samples) {
  const keys = [];
  for (const s of samples) for (const k of Object.keys(s)) if (!keys.includes(k)) keys.push(k);
  const cell = (v) => {
    if (v === null || v === undefined) return "";
    const text = typeof v === "number" ? String(Math.round(v * 1000) / 1000) : String(v);
    return /[",\n]/.test(text) ? `"${text.replaceAll('"', '""')}"` : text;
  };
  return [keys.join(","), ...samples.map((s) => keys.map((k) => cell(s[k])).join(","))].join("\n") + "\n";
}
