package io.systemcircuit.sdk;

import io.opentelemetry.api.trace.Span;
import io.opentelemetry.api.trace.SpanBuilder;
import io.opentelemetry.api.trace.Tracer;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.params.ParameterizedTest;
import org.junit.jupiter.params.provider.ValueSource;

import java.lang.reflect.Proxy;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

class SystemCircuitSdkTest {

    @Test
    void canonicalConstantsMatchContract() {
        assertEquals("systemcircuit.operation.id", SystemCircuitAttributes.ATTR_OPERATION_ID);
        assertEquals("systemcircuit.scenario.id", SystemCircuitAttributes.ATTR_SCENARIO_ID);
        assertEquals("systemcircuit.experiment.arm", SystemCircuitAttributes.ATTR_EXPERIMENT_ARM);
        assertEquals("systemcircuit.edge.kind", SystemCircuitAttributes.ATTR_EDGE_KIND);
        assertEquals("systemcircuit.schema.version", SystemCircuitAttributes.ATTR_SCHEMA_VERSION);
        assertEquals("1.0.0", SystemCircuitAttributes.SCHEMA_VERSION_V1);
    }

    @ParameterizedTest
    @ValueSource(strings = {
            // All 9 canonical blocked tokens
            "authorization",
            "cookie",
            "password",
            "token",
            "secret",
            "connection_string",
            "user_id",
            "body",
            "payload",
            // Mixed case
            "Authorization",
            "COOKIE",
            "PaSsWoRd",
            "AccessToken",
            "Client_Secret",
            "DB_CONNECTION_STRING",
            "USER_ID",
            "RequestBody",
            "EventPayload",
            // Prefixed / suffixed
            "http.request.header.authorization",
            "set-cookie",
            "db.password",
            "x-api-token",
            "app.client_secret",
            "db.connection_string.primary",
            "auth.user_id",
            "http.response.body",
            "messaging.payload.size"
    })
    void sensitiveKeysAreDetectedAndRejected(String key) {
        assertTrue(SystemCircuitAttributes.isSensitiveKey(key), "expected sensitive key: " + key);

        OperationAnnotation annotation = new OperationAnnotation("order.checkout");
        assertThrows(IllegalArgumentException.class, () -> annotation.tryAddTag(key, "redacted"));
    }

    @ParameterizedTest
    @ValueSource(strings = { "", "   ", "\t\n" })
    void emptyAndWhitespaceKeysAreRejected(String key) {
        OperationAnnotation annotation = new OperationAnnotation("order.checkout");
        assertThrows(IllegalArgumentException.class, () -> annotation.tryAddTag(key, "val"));
    }

    @Test
    void nullKeyIsRejected() {
        assertFalse(SystemCircuitAttributes.isSensitiveKey(null));
        OperationAnnotation annotation = new OperationAnnotation("order.checkout");
        assertThrows(IllegalArgumentException.class, () -> annotation.tryAddTag(null, "val"));
    }

    @Test
    void builderMaterializesSortedUnmodifiableAttributes() {
        OperationAnnotation annotation = new OperationAnnotation("order.inventory")
                .withScenario("checkout-peak")
                .withExperimentArm("candidate")
                .withEdgeKind("calls")
                .tryAddTag("retry.attempt", "1")
                .tryAddTag("http.request.method", "POST");

        assertEquals("order.inventory", annotation.getOperationId());
        assertEquals("checkout-peak", annotation.getScenarioId());
        assertEquals("candidate", annotation.getExperimentArm());
        assertEquals("calls", annotation.getEdgeKind());

        Map<String, String> attrs = annotation.toAttributes();
        assertEquals("order.inventory", attrs.get(SystemCircuitAttributes.ATTR_OPERATION_ID));
        assertEquals("checkout-peak", attrs.get(SystemCircuitAttributes.ATTR_SCENARIO_ID));
        assertEquals("candidate", attrs.get(SystemCircuitAttributes.ATTR_EXPERIMENT_ARM));
        assertEquals("calls", attrs.get(SystemCircuitAttributes.ATTR_EDGE_KIND));
        assertEquals("1.0.0", attrs.get(SystemCircuitAttributes.ATTR_SCHEMA_VERSION));
        assertEquals("POST", attrs.get("http.request.method"));
        assertEquals("1", attrs.get("retry.attempt"));

        // Deterministic sorted key order
        List<String> keys = new ArrayList<>(attrs.keySet());
        assertEquals(
                List.of(
                        "http.request.method",
                        "retry.attempt",
                        SystemCircuitAttributes.ATTR_EDGE_KIND,
                        SystemCircuitAttributes.ATTR_EXPERIMENT_ARM,
                        SystemCircuitAttributes.ATTR_OPERATION_ID,
                        SystemCircuitAttributes.ATTR_SCENARIO_ID,
                        SystemCircuitAttributes.ATTR_SCHEMA_VERSION
                ),
                keys
        );

        assertThrows(UnsupportedOperationException.class, () -> attrs.put("extra", "value"));
    }

    @Test
    void trySetSafeAttributeFiltersSensitiveAndEmptyKeys() {
        Map<String, String> recorded = new LinkedHashMap<>();
        Span span = recordingSpan(recorded);

        assertTrue(SystemCircuitTracer.trySetSafeAttribute(span, "http.request.method", "GET"));
        assertEquals("GET", recorded.get("http.request.method"));

        String[] rejected = {
                null,
                "",
                "   ",
                "authorization",
                "Authorization",
                "cookie",
                "set-cookie",
                "password",
                "db.password",
                "token",
                "x-api-token",
                "secret",
                "client_secret",
                "connection_string",
                "user_id",
                "body",
                "payload"
        };

        for (String key : rejected) {
            assertFalse(
                    SystemCircuitTracer.trySetSafeAttribute(span, key, "redacted"),
                    "expected key to be rejected: " + key
            );
        }

        assertFalse(SystemCircuitTracer.trySetSafeAttribute(null, "http.request.method", "GET"));
        assertFalse(SystemCircuitTracer.trySetSafeAttribute(span, "http.request.method", null));
        assertEquals(1, recorded.size());
    }

    @Test
    void startOperationRecordsCanonicalAndSafeAttributes() {
        List<String> startedSpanNames = new ArrayList<>();
        Map<String, String> recorded = new LinkedHashMap<>();
        Tracer tracer = recordingTracer(startedSpanNames, recorded);

        OperationAnnotation annotation = new OperationAnnotation("order.payment")
                .withScenario("synthetic-order")
                .withExperimentArm("baseline")
                .withEdgeKind("awaits")
                .tryAddTag("http.route", "/payments/authorize");

        Span span = SystemCircuitTracer.startOperation(tracer, "payment.authorize", annotation);
        assertNotNull(span);

        assertEquals(List.of("payment.authorize"), startedSpanNames);
        assertEquals("/payments/authorize", recorded.get("http.route"));
        assertEquals("order.payment", recorded.get(SystemCircuitAttributes.ATTR_OPERATION_ID));
        assertEquals("synthetic-order", recorded.get(SystemCircuitAttributes.ATTR_SCENARIO_ID));
        assertEquals("baseline", recorded.get(SystemCircuitAttributes.ATTR_EXPERIMENT_ARM));
        assertEquals("awaits", recorded.get(SystemCircuitAttributes.ATTR_EDGE_KIND));
        assertEquals("1.0.0", recorded.get(SystemCircuitAttributes.ATTR_SCHEMA_VERSION));
    }

    private static Span recordingSpan(Map<String, String> recorded) {
        return (Span) Proxy.newProxyInstance(
                Span.class.getClassLoader(),
                new Class<?>[] { Span.class },
                (proxy, method, args) -> {
                    if ("setAttribute".equals(method.getName())
                            && args != null
                            && args.length == 2
                            && args[0] instanceof String key
                            && args[1] instanceof String value) {
                        recorded.put(key, value);
                        return proxy;
                    }
                    if (method.getReturnType().equals(Span.class)) {
                        return proxy;
                    }
                    if (method.getReturnType().equals(boolean.class)) {
                        return false;
                    }
                    return null;
                }
        );
    }

    private static Tracer recordingTracer(List<String> spanNames, Map<String, String> recorded) {
        Span span = recordingSpan(recorded);
        SpanBuilder builder = (SpanBuilder) Proxy.newProxyInstance(
                SpanBuilder.class.getClassLoader(),
                new Class<?>[] { SpanBuilder.class },
                (proxy, method, args) -> {
                    if ("setAttribute".equals(method.getName())
                            && args != null
                            && args.length == 2
                            && args[0] instanceof String key
                            && args[1] instanceof String value) {
                        recorded.put(key, value);
                        return proxy;
                    }
                    if ("startSpan".equals(method.getName())) {
                        return span;
                    }
                    if (method.getReturnType().equals(SpanBuilder.class)) {
                        return proxy;
                    }
                    return null;
                }
        );

        return (Tracer) Proxy.newProxyInstance(
                Tracer.class.getClassLoader(),
                new Class<?>[] { Tracer.class },
                (proxy, method, args) -> {
                    if ("spanBuilder".equals(method.getName())
                            && args != null
                            && args.length == 1
                            && args[0] instanceof String name) {
                        spanNames.add(name);
                        return builder;
                    }
                    return null;
                }
        );
    }
}
