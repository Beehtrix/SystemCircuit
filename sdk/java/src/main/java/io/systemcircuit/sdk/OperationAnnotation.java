package io.systemcircuit.sdk;

import java.util.Collections;
import java.util.Map;
import java.util.Objects;
import java.util.TreeMap;

/**
 * Builder for canonical SystemCircuit operation metadata attached to OpenTelemetry spans.
 *
 * <p>Rejects empty/whitespace-only keys and sensitive keys (such as {@code authorization},
 * {@code cookie}, {@code password}, {@code token}, {@code secret}, {@code connection_string},
 * {@code user_id}, {@code body}, and {@code payload}) via
 * {@link SystemCircuitAttributes#isSensitiveKey(String)}.
 */
public final class OperationAnnotation {

    private final String operationId;
    private String scenarioId;
    private String experimentArm;
    private String edgeKind;
    private final TreeMap<String, String> extraTags = new TreeMap<>();

    /**
     * Creates a new {@link OperationAnnotation} with the given canonical {@code operationId}.
     *
     * @param operationId canonical business operation identifier
     */
    public OperationAnnotation(String operationId) {
        this.operationId = Objects.requireNonNull(operationId, "operationId must not be null");
    }

    /**
     * Attaches a canonical {@code systemcircuit.scenario.id} value.
     *
     * @param scenarioId scenario identifier
     * @return this builder
     */
    public OperationAnnotation withScenario(String scenarioId) {
        this.scenarioId = scenarioId;
        return this;
    }

    /**
     * Attaches a canonical {@code systemcircuit.experiment.arm} value.
     *
     * @param experimentArm experiment arm (for example {@code baseline} or {@code candidate})
     * @return this builder
     */
    public OperationAnnotation withExperimentArm(String experimentArm) {
        this.experimentArm = experimentArm;
        return this;
    }

    /**
     * Attaches a canonical {@code systemcircuit.edge.kind} value.
     *
     * @param edgeKind causal edge kind metadata
     * @return this builder
     */
    public OperationAnnotation withEdgeKind(String edgeKind) {
        this.edgeKind = edgeKind;
        return this;
    }

    /**
     * Attaches an additional tag after enforcing non-empty and sensitive-key validation.
     *
     * @param key attribute key
     * @param value attribute value
     * @return this builder
     * @throws IllegalArgumentException if {@code key} is null, blank, or matches a sensitive token,
     *                                  or if {@code value} is null
     */
    public OperationAnnotation tryAddTag(String key, String value) {
        if (key == null || key.isBlank()) {
            throw new IllegalArgumentException("annotation tag key must not be empty");
        }
        if (SystemCircuitAttributes.isSensitiveKey(key)) {
            throw new IllegalArgumentException(
                    "refusing to attach sensitive telemetry attribute key '" + key + "'");
        }
        if (value == null) {
            throw new IllegalArgumentException("annotation tag value must not be null");
        }
        this.extraTags.put(key, value);
        return this;
    }

    /** Returns the canonical business operation identifier. */
    public String getOperationId() {
        return operationId;
    }

    /** Returns the optional scenario identifier, or {@code null} if unset. */
    public String getScenarioId() {
        return scenarioId;
    }

    /** Returns the optional experiment arm identifier, or {@code null} if unset. */
    public String getExperimentArm() {
        return experimentArm;
    }

    /** Returns the optional causal edge kind metadata, or {@code null} if unset. */
    public String getEdgeKind() {
        return edgeKind;
    }

    /** Returns an unmodifiable sorted view of the validated extra tags. */
    public Map<String, String> getExtraTags() {
        return Collections.unmodifiableMap(new TreeMap<>(extraTags));
    }

    /**
     * Materializes all canonical and extra attributes into an unmodifiable, deterministically
     * sorted {@link Map}. Canonical attributes always take precedence over extra tags.
     *
     * @return unmodifiable sorted map of attributes
     */
    public Map<String, String> toAttributes() {
        TreeMap<String, String> attrs = new TreeMap<>(extraTags);
        attrs.put(SystemCircuitAttributes.ATTR_OPERATION_ID, operationId);
        attrs.put(SystemCircuitAttributes.ATTR_SCHEMA_VERSION, SystemCircuitAttributes.SCHEMA_VERSION_V1);
        if (scenarioId != null) {
            attrs.put(SystemCircuitAttributes.ATTR_SCENARIO_ID, scenarioId);
        }
        if (experimentArm != null) {
            attrs.put(SystemCircuitAttributes.ATTR_EXPERIMENT_ARM, experimentArm);
        }
        if (edgeKind != null) {
            attrs.put(SystemCircuitAttributes.ATTR_EDGE_KIND, edgeKind);
        }
        return Collections.unmodifiableMap(attrs);
    }
}
