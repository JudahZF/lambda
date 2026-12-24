import type { CborValue } from "@/engine/cbor";
import type { DspUse, EngineStatus } from "@/engine/types";

const LIMIT_DSP_BUDGET = 0;

function dspUse(used: CborValue | undefined, budget: CborValue | undefined): DspUse | null {
  return typeof used === "number" && typeof budget === "number" ? { usedNs: used, budgetNs: budget } : null;
}

function field(value: CborValue | undefined, key: number): CborValue | undefined {
  return value instanceof Map ? value.get(key) : undefined;
}

/**
 * The status after an engine message (spec/protocol.cddl, engine-message).
 * The engine sends capabilities to every client when a new plan changes the load,
 * and a host report when the reasons why the show does not run change.
 * Returns `engine` itself when the message says nothing about the DSP load.
 */
export function applyDspMessage(engine: EngineStatus, message: CborValue): EngineStatus {
  if (!Array.isArray(message)) return engine;
  const [kind, body] = message;
  switch (kind) {
    case 0: // Hello: a new engine session; its capabilities and host report follow
      return { ...engine, runningLoad: null, refusedLoad: null };
    case 2: { // Capabilities: budget (9), its dsp-load (1)
      const load = field(field(body, 9), 1);
      return { ...engine, runningLoad: dspUse(field(load, 0), field(load, 1)) };
    }
    case 7: { // Host: a fault (1) means no engine runs; reasons (2) why the show is silent
      const reasons = field(body, 2);
      const reason = Array.isArray(reasons)
        ? reasons.find((r) => field(r, 0) === LIMIT_DSP_BUDGET)
        : undefined;
      return {
        ...engine,
        runningLoad: field(body, 1) === undefined ? engine.runningLoad : null,
        refusedLoad: dspUse(field(reason, 1), field(reason, 2)),
      };
    }
    case 10: { // Access: full, mix or view
      const code = Array.isArray(body) ? body[0] : undefined;
      return { ...engine, access: code === 0 ? "full" : code === 1 ? "mix" : "view" };
    }
    default:
      return engine;
  }
}

/** The DSP budget notice, or null while the load is safe or not known. */
export function dspOverload(engine: EngineStatus): { silent: boolean; message: string } | null {
  // A Mix client gets no operator notices (docs/ui-design.md §2.1).
  if (engine.mode !== "live" || engine.connection !== "connected" || engine.access === "mix") return null;
  const { runningLoad, refusedLoad } = engine;
  // A show that the budget refuses is silent, with a running load of 0: the reason has its need.
  const silent = refusedLoad !== null;
  const load = refusedLoad ?? runningLoad;
  if (!load || (!silent && load.usedNs <= load.budgetNs)) return null;
  const effect = silent ? "Audio is silent" : "Audio may drop out";
  // Without a usable cost table for this rate and block size the need is the largest u64.
  if (!Number.isSafeInteger(load.usedNs)) {
    return {
      silent,
      message: `${effect}: no usable DSP costs for this rate and block size. Measure the DSP costs again with the lambda-engine calibrate command.`,
    };
  }
  const ms = (ns: number) => `${(ns / 1e6).toFixed(3)} ms`;
  return {
    silent,
    message:
      `${effect}: the show needs ${ms(load.usedNs)} per block, budget ${ms(load.budgetNs)}. ` +
      "Disable or remove inserts, or increase the block size or worker count in a paired client with engine settings. This web console cannot change them.",
  };
}
