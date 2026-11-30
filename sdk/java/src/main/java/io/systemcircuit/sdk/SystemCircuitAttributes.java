package io.systemcircuit.sdk;

import java.util.List;
import java.util.Locale;

/**
 * Canonical SystemCircuit telemetry attribute keys and sensitive-key enforcement helpers
 * matching SystemCircuit's {@code v1.0.0} contract and {@code SECURITY.md} denylist.
 */
public final class SystemCircuitAttributes {

    /** Canonical attribute key for business operation identity. */
    public static final String ATTR_OPERATION_ID = "systemcircuit.operation.id";

    /** Canonical attribute key for scenario identifier. */
    public static final String ATTR_SCENARIO_ID = "systemcircuit.scenario.id";

    /** Canonical attribute key for experiment arm ({@code baseline} or {@code candidate}). */
    public static final String ATTR_EXPERIMENT_ARM = "systemcircuit.experiment.arm";

    /** Canonical attribute key for causal edge kind metadata. */
    public static final String ATTR_EDGE_KIND = "systemcircuit.edge.kind";

    /** Canonical attribute key for the SystemCircuit contract schema version. */
    public static final String ATTR_SCHEMA_VERSION = "systemcircuit.schema.version";

    /** SystemCircuit v1 contract schema version string. */
    public static final String SCHEMA_VERSION_V1 = "1.0.0";

    /** Blocked sensitive attribute key substrings (case-insensitive). */
    public static final List<String> BLOCKED_SENSITIVE_KEYS = List.of(
            "authorization",
            "cookie",
            "password",
            "token",
            "secret",
            "connection_string",
            "user_id",
            "body",
            "payload"
    );

    private SystemCircuitAttributes() {
    }

    /**
     * Returns {@code true} if {@code key} matches any blocked sensitive attribute token
     * (case-insensitive substring match).
     *
     * @param key attribute key to inspect
     * @return {@code true} if the key is considered sensitive; {@code false} otherwise
     */
    public static boolean isSensitiveKey(String key) {
        if (key == null) {
            return false;
        }
        String lower = key.toLowerCase(Locale.ROOT);
        for (String blocked : BLOCKED_SENSITIVE_KEYS) {
            if (lower.contains(blocked)) {
                return true;
            }
        }
        return false;
    }
}
