#include <systemcircuit/sdk.hpp>

#include <iostream>
#include <map>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

namespace {

int g_failures = 0;

void expect_true(bool condition, const std::string& message) {
    if (!condition) {
        std::cerr << "FAIL: " << message << '\n';
        ++g_failures;
    }
}

void expect_eq(std::string_view actual, std::string_view expected, const std::string& label) {
    if (actual != expected) {
        std::cerr << "FAIL: " << label << " expected \"" << expected << "\", got \"" << actual
                  << "\"\n";
        ++g_failures;
    }
}

struct FakeSpan {
    std::map<std::string, std::string> attrs;
    std::vector<std::pair<std::string, std::string>> order;

    void SetAttribute(std::string_view key, std::string_view value) {
        attrs[std::string(key)] = std::string(value);
        order.emplace_back(std::string(key), std::string(value));
    }
};

void test_canonical_constants() {
    expect_eq(systemcircuit::kAttrOperationId, "systemcircuit.operation.id", "kAttrOperationId");
    expect_eq(systemcircuit::kAttrScenarioId, "systemcircuit.scenario.id", "kAttrScenarioId");
    expect_eq(
        systemcircuit::kAttrExperimentArm, "systemcircuit.experiment.arm", "kAttrExperimentArm");
    expect_eq(systemcircuit::kAttrEdgeKind, "systemcircuit.edge.kind", "kAttrEdgeKind");
    expect_eq(
        systemcircuit::kAttrSchemaVersion, "systemcircuit.schema.version", "kAttrSchemaVersion");
    expect_eq(systemcircuit::kSchemaVersionV1, "1.0.0", "kSchemaVersionV1");
}

void test_sensitive_key_detection() {
    const std::vector<std::string_view> blocked = {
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
        "messaging.payload.size",
    };

    for (std::string_view key : blocked) {
        expect_true(
            systemcircuit::is_sensitive_key(key),
            "expected sensitive key to be blocked: " + std::string(key));
    }

    const std::vector<std::string_view> safe = {
        "systemcircuit.operation.id",
        "systemcircuit.scenario.id",
        "http.request.method",
        "http.route",
        "http.response.status_code",
        "db.system",
        "retry.attempt",
        "",
    };

    for (std::string_view key : safe) {
        expect_true(
            !systemcircuit::is_sensitive_key(key),
            "expected safe key not to be marked sensitive: " + std::string(key));
    }
}

void test_operation_annotation_builder() {
    systemcircuit::OperationAnnotation ann("order.inventory");
    ann.with_scenario("checkout-peak")
        .with_experiment_arm("candidate")
        .with_edge_kind("calls");

    expect_true(ann.try_add_tag("http.request.method", "POST"), "safe tag should be accepted");
    expect_true(ann.try_add_tag("retry.attempt", "1"), "safe tag should be accepted");

    // Empty / whitespace-only keys rejected
    expect_true(!ann.try_add_tag("", "val"), "empty key should be rejected");
    expect_true(!ann.try_add_tag("   ", "val"), "whitespace key should be rejected");
    expect_true(!ann.try_add_tag("\t\n", "val"), "tab/newline key should be rejected");

    // Sensitive keys rejected
    const std::vector<std::string_view> rejected = {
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
        "payload",
    };
    for (std::string_view key : rejected) {
        expect_true(
            !ann.try_add_tag(key, "redacted"),
            "try_add_tag should reject sensitive key: " + std::string(key));
    }

    const auto attrs = ann.to_attributes();
    expect_eq(attrs.at(std::string(systemcircuit::kAttrOperationId)), "order.inventory", "op id");
    expect_eq(attrs.at(std::string(systemcircuit::kAttrScenarioId)), "checkout-peak", "scenario");
    expect_eq(attrs.at(std::string(systemcircuit::kAttrExperimentArm)), "candidate", "arm");
    expect_eq(attrs.at(std::string(systemcircuit::kAttrEdgeKind)), "calls", "edge kind");
    expect_eq(attrs.at(std::string(systemcircuit::kAttrSchemaVersion)), "1.0.0", "schema version");
    expect_eq(attrs.at("http.request.method"), "POST", "http.request.method");
    expect_eq(attrs.at("retry.attempt"), "1", "retry.attempt");
    expect_true(attrs.size() == 7, "expected exactly 7 attributes");
}

void test_try_set_safe_attribute() {
    FakeSpan span;

    expect_true(
        systemcircuit::try_set_safe_attribute(span, "http.request.method", "GET"),
        "safe attribute should be set");
    expect_eq(span.attrs.at("http.request.method"), "GET", "recorded safe attribute");

    const std::vector<std::string_view> rejected = {
        "",
        "   ",
        "authorization",
        "Authorization",
        "cookie",
        "password",
        "db.password",
        "token",
        "x-api-token",
        "secret",
        "connection_string",
        "user_id",
        "body",
        "payload",
    };
    for (std::string_view key : rejected) {
        expect_true(
            !systemcircuit::try_set_safe_attribute(span, key, "redacted"),
            "try_set_safe_attribute should reject key: " + std::string(key));
    }

    expect_true(span.attrs.size() == 1, "only 1 safe attribute should have been recorded");
}

void test_apply_annotation() {
    systemcircuit::OperationAnnotation ann("order.payment");
    ann.with_scenario("synthetic-order")
        .with_experiment_arm("baseline")
        .with_edge_kind("awaits");
    expect_true(ann.try_add_tag("http.route", "/payments/authorize"), "safe tag accepted");

    FakeSpan span;
    systemcircuit::apply_annotation(span, ann);

    expect_eq(span.attrs.at("http.route"), "/payments/authorize", "applied http.route");
    expect_eq(
        span.attrs.at(std::string(systemcircuit::kAttrOperationId)), "order.payment", "applied op");
    expect_eq(
        span.attrs.at(std::string(systemcircuit::kAttrScenarioId)),
        "synthetic-order",
        "applied scenario");
    expect_eq(
        span.attrs.at(std::string(systemcircuit::kAttrExperimentArm)), "baseline", "applied arm");
    expect_eq(span.attrs.at(std::string(systemcircuit::kAttrEdgeKind)), "awaits", "applied edge");
    expect_eq(
        span.attrs.at(std::string(systemcircuit::kAttrSchemaVersion)), "1.0.0", "applied schema");
    expect_true(span.order.size() == 6, "expected 6 attributes applied in sorted order");
    expect_eq(span.order[0].first, "http.route", "first sorted key");
    expect_eq(span.order[5].first, "systemcircuit.schema.version", "last sorted key");
}

}  // namespace

int main() {
    test_canonical_constants();
    test_sensitive_key_detection();
    test_operation_annotation_builder();
    test_try_set_safe_attribute();
    test_apply_annotation();

    if (g_failures > 0) {
        std::cerr << g_failures << " test failure(s)\n";
        return 1;
    }
    std::cout << "All SystemCircuit C++17 SDK tests passed.\n";
    return 0;
}
