package io.systemcircuit.sdk;

import io.opentelemetry.api.trace.Span;
import io.opentelemetry.api.trace.SpanBuilder;
import io.opentelemetry.api.trace.Tracer;

import java.util.Map;
import java.util.Objects;

/**
 * OpenTelemetry tracing helpers for starting SystemCircuit-annotated spans and attaching
 * safe telemetry attributes.
 */
public final class SystemCircuitTracer {

    private SystemCircuitTracer() {
    }

    /**
     * Starts a new OpenTelemetry {@link Span} with all canonical and safe extra attributes from
     * {@code annotation} applied in deterministic sorted key order.
     *
     * @param tracer OpenTelemetry tracer
     * @param spanName span name
     * @param annotation SystemCircuit operation annotation
     * @return started OpenTelemetry span
     */
    public static Span startOperation(Tracer tracer, String spanName, OperationAnnotation annotation) {
        Objects.requireNonNull(tracer, "tracer must not be null");
        Objects.requireNonNull(spanName, "spanName must not be null");
        Objects.requireNonNull(annotation, "annotation must not be null");

        SpanBuilder builder = tracer.spanBuilder(spanName);
        for (Map.Entry<String, String> entry : annotation.toAttributes().entrySet()) {
            String key = entry.getKey();
            String value = entry.getValue();
            if (key != null && !key.isBlank() && value != null && !SystemCircuitAttributes.isSensitiveKey(key)) {
                builder.setAttribute(key, value);
            }
        }
        return builder.startSpan();
    }

    /**
     * Sets {@code key=value} on {@code span} only if {@code span} is non-null, {@code key} is
     * non-null and not blank, {@code value} is non-null, and {@code key} is not sensitive.
     *
     * @param span OpenTelemetry span
     * @param key attribute key
     * @param value attribute value
     * @return {@code true} if the attribute was applied; {@code false} if rejected
     */
    public static boolean trySetSafeAttribute(Span span, String key, String value) {
        if (span == null || key == null || key.isBlank() || value == null
                || SystemCircuitAttributes.isSensitiveKey(key)) {
            return false;
        }
        span.setAttribute(key, value);
        return true;
    }
}
