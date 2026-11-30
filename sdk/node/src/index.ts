import type { Span, Tracer } from "@opentelemetry/api";

/** Canonical OpenTelemetry attribute key for business operation identity. */
export const ATTR_OPERATION_ID = "systemcircuit.operation.id" as const;

/** Canonical OpenTelemetry attribute key for scenario identifier. */
export const ATTR_SCENARIO_ID = "systemcircuit.scenario.id" as const;

/** Canonical OpenTelemetry attribute key for experiment arm (`baseline` or `candidate`). */
export const ATTR_EXPERIMENT_ARM = "systemcircuit.experiment.arm" as const;

/** Canonical OpenTelemetry attribute key for causal edge kind metadata. */
export const ATTR_EDGE_KIND = "systemcircuit.edge.kind" as const;

/** Canonical OpenTelemetry attribute key for the SystemCircuit contract schema version. */
export const ATTR_SCHEMA_VERSION = "systemcircuit.schema.version" as const;

/** Canonical SystemCircuit attribute keys grouped for convenience. */
export const SYSTEMCIRCUIT_ATTRIBUTES = Object.freeze({
  OPERATION_ID: ATTR_OPERATION_ID,
  SCENARIO_ID: ATTR_SCENARIO_ID,
  EXPERIMENT_ARM: ATTR_EXPERIMENT_ARM,
  EDGE_KIND: ATTR_EDGE_KIND,
  SCHEMA_VERSION: ATTR_SCHEMA_VERSION,
});

/** Canonical SystemCircuit contract schema version v1. */
export const SCHEMA_VERSION_V1 = "1.0.0" as const;

/**
 * Explicitly denied sensitive attribute key substrings per `SECURITY.md`.
 *
 * Any attribute whose lowercase key equals or contains one of these tokens is rejected
 * so credentials, tokens, cookies, and request payloads cannot be attached as telemetry attributes.
 */
export const BLOCKED_SENSITIVE_KEYS = Object.freeze([
  "authorization",
  "cookie",
  "password",
  "token",
  "secret",
  "connection_string",
  "user_id",
  "body",
  "payload",
] as const);

/**
 * Returns `true` if `key` matches any blocked sensitive attribute token (case-insensitive).
 */
export function isSensitiveKey(key: string): boolean {
  const lower = key.toLowerCase();
  return BLOCKED_SENSITIVE_KEYS.some(
    (blocked) => lower === blocked || lower.includes(blocked),
  );
}

/**
 * Safe builder for canonical SystemCircuit operation metadata attached to OpenTelemetry spans.
 *
 * Rejects empty/whitespace-only keys and sensitive keys (such as `authorization`, `password`,
 * `token`, `cookie`, `secret`, `connection_string`, `user_id`, `body`, and `payload`).
 */
export class OperationAnnotation {
  readonly #operationId: string;
  #scenarioId?: string;
  #experimentArm?: string;
  #edgeKind?: string;
  readonly #extraTags = new Map<string, string>();

  constructor(operationId: string) {
    this.#operationId = operationId;
  }

  /** Returns the canonical business operation identifier. */
  get operationId(): string {
    return this.#operationId;
  }

  /** Returns the optional scenario identifier. */
  get scenarioId(): string | undefined {
    return this.#scenarioId;
  }

  /** Returns the optional experiment arm identifier. */
  get experimentArm(): string | undefined {
    return this.#experimentArm;
  }

  /** Returns the optional edge kind metadata. */
  get edgeKind(): string | undefined {
    return this.#edgeKind;
  }

  /** Attaches a canonical `systemcircuit.scenario.id` value. */
  withScenario(scenarioId: string): this {
    this.#scenarioId = scenarioId;
    return this;
  }

  /** Attaches a canonical `systemcircuit.experiment.arm` value. */
  withExperimentArm(experimentArm: string): this {
    this.#experimentArm = experimentArm;
    return this;
  }

  /** Attaches a canonical `systemcircuit.edge.kind` value. */
  withEdgeKind(edgeKind: string): this {
    this.#edgeKind = edgeKind;
    return this;
  }

  /**
   * Attempts to attach an additional tag after enforcing non-empty and sensitive-key checks.
   *
   * Throws an `Error` if `key` is empty/whitespace-only or matches any blocked sensitive token.
   */
  tryAddTag(key: string, value: string): this {
    if (key.trim().length === 0) {
      throw new Error("annotation tag key must not be empty");
    }
    if (isSensitiveKey(key)) {
      throw new Error(
        `refusing to attach sensitive telemetry attribute key '${key}'`,
      );
    }
    this.#extraTags.set(key, value);
    return this;
  }

  /**
   * Materializes all canonical and extra attributes into a deterministic key-sorted object.
   */
  toAttributes(): Record<string, string> {
    const entries = new Map<string, string>(this.#extraTags);
    entries.set(ATTR_OPERATION_ID, this.#operationId);
    entries.set(ATTR_SCHEMA_VERSION, SCHEMA_VERSION_V1);
    if (this.#scenarioId !== undefined) {
      entries.set(ATTR_SCENARIO_ID, this.#scenarioId);
    }
    if (this.#experimentArm !== undefined) {
      entries.set(ATTR_EXPERIMENT_ARM, this.#experimentArm);
    }
    if (this.#edgeKind !== undefined) {
      entries.set(ATTR_EDGE_KIND, this.#edgeKind);
    }

    const sorted: Record<string, string> = {};
    for (const key of [...entries.keys()].sort()) {
      const value = entries.get(key);
      if (value !== undefined) {
        sorted[key] = value;
      }
    }
    return sorted;
  }
}

/**
 * Sets `key` and `value` on an OpenTelemetry `Span` only if `key` is non-empty and not sensitive.
 *
 * Returns `true` if the attribute was set, or `false` if rejected.
 */
export function trySetSafeAttribute(
  span: Span,
  key: string,
  value: string,
): boolean {
  if (key.trim().length === 0 || isSensitiveKey(key)) {
    return false;
  }
  span.setAttribute(key, value);
  return true;
}

function isPromiseLike<T>(value: unknown): value is PromiseLike<T> {
  return (
    value !== null &&
    (typeof value === "object" || typeof value === "function") &&
    typeof (value as { then?: unknown }).then === "function"
  );
}

/**
 * Executes `fn` inside an active OpenTelemetry span annotated with SystemCircuit canonical attributes.
 *
 * Automatically ends the span when `fn` completes (both synchronous and Promise-returning callbacks).
 */
export function withOperationSpan<T>(
  tracer: Tracer,
  name: string,
  annotation: OperationAnnotation,
  fn: (span: Span) => T,
): T {
  return tracer.startActiveSpan(
    name,
    { attributes: annotation.toAttributes() },
    (span: Span): T => {
      let ended = false;
      const endOnce = (): void => {
        if (!ended) {
          ended = true;
          span.end();
        }
      };

      try {
        const result = fn(span);
        if (isPromiseLike(result)) {
          return Promise.resolve(result).finally(endOnce) as T;
        }
        endOnce();
        return result;
      } catch (error) {
        endOnce();
        throw error;
      }
    },
  );
}
