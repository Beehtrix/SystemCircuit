#pragma once

#include <algorithm>
#include <array>
#include <cctype>
#include <map>
#include <optional>
#include <string>
#include <string_view>
#include <utility>

namespace systemcircuit {

/// Canonical attribute key for business operation identity.
inline constexpr std::string_view kAttrOperationId = "systemcircuit.operation.id";

/// Canonical attribute key for scenario identifier.
inline constexpr std::string_view kAttrScenarioId = "systemcircuit.scenario.id";

/// Canonical attribute key for experiment arm (`baseline` or `candidate`).
inline constexpr std::string_view kAttrExperimentArm = "systemcircuit.experiment.arm";

/// Canonical attribute key for causal edge kind metadata.
inline constexpr std::string_view kAttrEdgeKind = "systemcircuit.edge.kind";

/// Canonical attribute key for the SystemCircuit contract schema version.
inline constexpr std::string_view kAttrSchemaVersion = "systemcircuit.schema.version";

/// SystemCircuit v1 contract schema version string.
inline constexpr std::string_view kSchemaVersionV1 = "1.0.0";

/// Blocked sensitive attribute key substrings (case-insensitive) per SECURITY.md.
inline constexpr std::array<std::string_view, 9> kBlockedSensitiveKeys = {
    "authorization",
    "cookie",
    "password",
    "token",
    "secret",
    "connection_string",
    "user_id",
    "body",
    "payload",
};

namespace detail {

inline bool is_blank(std::string_view value) {
    return std::all_of(value.begin(), value.end(), [](unsigned char ch) {
        return std::isspace(ch) != 0;
    });
}

}  // namespace detail

/// Returns true if `key` matches any blocked sensitive attribute token
/// (case-insensitive substring match).
inline bool is_sensitive_key(std::string_view key) {
    std::string lower;
    lower.reserve(key.size());
    for (unsigned char ch : key) {
        lower.push_back(static_cast<char>(std::tolower(ch)));
    }
    for (std::string_view blocked : kBlockedSensitiveKeys) {
        if (lower.find(blocked) != std::string::npos) {
            return true;
        }
    }
    return false;
}

/// Safe builder for canonical SystemCircuit operation metadata attached to spans.
///
/// Rejects empty/whitespace-only keys and sensitive keys (such as `authorization`,
/// `cookie`, `password`, `token`, `secret`, `connection_string`, `user_id`, `body`,
/// and `payload`) via `is_sensitive_key`.
class OperationAnnotation {
public:
    explicit OperationAnnotation(std::string operation_id)
        : operation_id_(std::move(operation_id)) {}

    /// Attaches a canonical `systemcircuit.scenario.id` value.
    OperationAnnotation& with_scenario(std::string scenario_id) {
        scenario_id_ = std::move(scenario_id);
        return *this;
    }

    /// Attaches a canonical `systemcircuit.experiment.arm` value.
    OperationAnnotation& with_experiment_arm(std::string experiment_arm) {
        experiment_arm_ = std::move(experiment_arm);
        return *this;
    }

    /// Attaches a canonical `systemcircuit.edge.kind` value.
    OperationAnnotation& with_edge_kind(std::string edge_kind) {
        edge_kind_ = std::move(edge_kind);
        return *this;
    }

    /// Attempts to attach an additional tag after enforcing non-empty and sensitive-key validation.
    /// Returns true if accepted, or false if `key` is blank or sensitive.
    bool try_add_tag(std::string_view key, std::string value) {
        if (detail::is_blank(key) || is_sensitive_key(key)) {
            return false;
        }
        extra_tags_[std::string(key)] = std::move(value);
        return true;
    }

    const std::string& operation_id() const noexcept { return operation_id_; }
    const std::optional<std::string>& scenario_id() const noexcept { return scenario_id_; }
    const std::optional<std::string>& experiment_arm() const noexcept { return experiment_arm_; }
    const std::optional<std::string>& edge_kind() const noexcept { return edge_kind_; }
    const std::map<std::string, std::string>& extra_tags() const noexcept { return extra_tags_; }

    /// Materializes all canonical and extra attributes into a deterministically sorted map.
    /// Canonical attributes always take precedence over extra tags.
    std::map<std::string, std::string> to_attributes() const {
        std::map<std::string, std::string> attrs = extra_tags_;
        attrs[std::string(kAttrOperationId)] = operation_id_;
        attrs[std::string(kAttrSchemaVersion)] = std::string(kSchemaVersionV1);
        if (scenario_id_.has_value()) {
            attrs[std::string(kAttrScenarioId)] = *scenario_id_;
        }
        if (experiment_arm_.has_value()) {
            attrs[std::string(kAttrExperimentArm)] = *experiment_arm_;
        }
        if (edge_kind_.has_value()) {
            attrs[std::string(kAttrEdgeKind)] = *edge_kind_;
        }
        return attrs;
    }

private:
    std::string operation_id_;
    std::optional<std::string> scenario_id_;
    std::optional<std::string> experiment_arm_;
    std::optional<std::string> edge_kind_;
    std::map<std::string, std::string> extra_tags_;
};

/// Attaches `key=value` to `span` via `span.SetAttribute(key, value)` only if `key`
/// is non-blank and not sensitive. Compatible with `opentelemetry::trace::Span::SetAttribute`.
template <typename Span>
inline bool try_set_safe_attribute(Span& span, std::string_view key, std::string_view value) {
    if (detail::is_blank(key) || is_sensitive_key(key)) {
        return false;
    }
    const std::string owned_key(key);
    const std::string owned_value(value);
    span.SetAttribute(owned_key.c_str(), owned_value.c_str());
    return true;
}

/// Applies all canonical and safe extra attributes from `ann` onto `span` in deterministic
/// sorted key order. Compatible with `opentelemetry::trace::Span::SetAttribute`.
template <typename Span>
inline void apply_annotation(Span& span, const OperationAnnotation& ann) {
    for (const auto& [key, value] : ann.to_attributes()) {
        try_set_safe_attribute(span, key, value);
    }
}

}  // namespace systemcircuit
