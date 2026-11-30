// Package systemcircuit provides canonical operation annotation helpers and
// sensitive-attribute enforcement for SystemCircuit OpenTelemetry instrumentation.
//
// The core package has zero external dependencies and exposes a minimal
// SpanAttributeSetter interface that adapts cleanly to go.opentelemetry.io/otel/trace.Span.
package systemcircuit

import (
	"errors"
	"fmt"
	"sort"
	"strings"
)

const (
	// AttrOperationID is the canonical attribute key for business operation identity.
	AttrOperationID = "systemcircuit.operation.id"

	// AttrScenarioID is the canonical attribute key for scenario identifier.
	AttrScenarioID = "systemcircuit.scenario.id"

	// AttrExperimentArm is the canonical attribute key for experiment arm (baseline or candidate).
	AttrExperimentArm = "systemcircuit.experiment.arm"

	// AttrEdgeKind is the canonical attribute key for causal edge kind metadata.
	AttrEdgeKind = "systemcircuit.edge.kind"

	// AttrSchemaVersion is the canonical attribute key for the SystemCircuit contract schema version.
	AttrSchemaVersion = "systemcircuit.schema.version"

	// SchemaVersionV1 is the v1 SystemCircuit telemetry contract schema version.
	SchemaVersionV1 = "1.0.0"
)

var (
	// ErrEmptyAttributeKey is returned when an attribute key is empty or whitespace-only.
	ErrEmptyAttributeKey = errors.New("systemcircuit: annotation tag key must not be empty")

	// ErrSensitiveAttributeKey is returned when an attribute key matches a blocked sensitive token.
	ErrSensitiveAttributeKey = errors.New("systemcircuit: refusing to attach sensitive telemetry attribute key")
)

var blockedSensitiveKeys = [...]string{
	"authorization",
	"cookie",
	"password",
	"token",
	"secret",
	"connection_string",
	"user_id",
	"body",
	"payload",
}

// SpanAttributeSetter is a minimal interface for attaching string telemetry attributes to a span.
//
// Callers using go.opentelemetry.io/otel/trace.Span can adapt a span via SpanAttributeSetterFunc:
//
//	setter := systemcircuit.SpanAttributeSetterFunc(func(key, value string) {
//		span.SetAttributes(attribute.String(key, value))
//	})
type SpanAttributeSetter interface {
	SetAttribute(key, value string)
}

// SpanAttributeSetterFunc adapts a plain function to SpanAttributeSetter.
type SpanAttributeSetterFunc func(key, value string)

// SetAttribute invokes f(key, value).
func (f SpanAttributeSetterFunc) SetAttribute(key, value string) {
	if f != nil {
		f(key, value)
	}
}

// IsSensitiveKey reports whether key matches any blocked sensitive attribute token
// (case-insensitive substring match), matching SystemCircuit's SECURITY.md contract.
func IsSensitiveKey(key string) bool {
	lower := strings.ToLower(key)
	for _, blocked := range blockedSensitiveKeys {
		if strings.Contains(lower, blocked) {
			return true
		}
	}
	return false
}

// OperationAnnotation builds canonical SystemCircuit operation metadata for telemetry spans
// while rejecting sensitive or empty attribute keys.
type OperationAnnotation struct {
	operationID   string
	scenarioID    string
	experimentArm string
	edgeKind      string
	extraTags     map[string]string
}

// NewOperationAnnotation creates a new OperationAnnotation for the given canonical operation ID.
func NewOperationAnnotation(operationID string) *OperationAnnotation {
	return &OperationAnnotation{
		operationID: operationID,
		extraTags:   make(map[string]string),
	}
}

// WithScenario attaches a canonical systemcircuit.scenario.id value.
func (a *OperationAnnotation) WithScenario(scenarioID string) *OperationAnnotation {
	a.scenarioID = scenarioID
	return a
}

// WithExperimentArm attaches a canonical systemcircuit.experiment.arm value.
func (a *OperationAnnotation) WithExperimentArm(arm string) *OperationAnnotation {
	a.experimentArm = arm
	return a
}

// WithEdgeKind attaches a canonical systemcircuit.edge.kind value.
func (a *OperationAnnotation) WithEdgeKind(edgeKind string) *OperationAnnotation {
	a.edgeKind = edgeKind
	return a
}

// TryAddTag attaches an additional attribute after validating that key is non-empty
// and does not match any blocked sensitive token.
func (a *OperationAnnotation) TryAddTag(key, value string) error {
	if strings.TrimSpace(key) == "" {
		return ErrEmptyAttributeKey
	}
	if IsSensitiveKey(key) {
		return fmt.Errorf("%w: %q", ErrSensitiveAttributeKey, key)
	}
	if a.extraTags == nil {
		a.extraTags = make(map[string]string)
	}
	a.extraTags[key] = value
	return nil
}

// OperationID returns the canonical business operation identifier.
func (a *OperationAnnotation) OperationID() string {
	return a.operationID
}

// ScenarioID returns the optional scenario identifier.
func (a *OperationAnnotation) ScenarioID() string {
	return a.scenarioID
}

// ExperimentArm returns the optional experiment arm identifier.
func (a *OperationAnnotation) ExperimentArm() string {
	return a.experimentArm
}

// EdgeKind returns the optional edge kind metadata.
func (a *OperationAnnotation) EdgeKind() string {
	return a.edgeKind
}

// ExtraTags returns a copy of the validated extra tags.
func (a *OperationAnnotation) ExtraTags() map[string]string {
	out := make(map[string]string, len(a.extraTags))
	for k, v := range a.extraTags {
		out[k] = v
	}
	return out
}

// ToAttributes materializes all canonical and extra attributes into a new map.
// Canonical attributes always take precedence over extra tags.
func (a *OperationAnnotation) ToAttributes() map[string]string {
	attrs := make(map[string]string, len(a.extraTags)+5)
	for k, v := range a.extraTags {
		attrs[k] = v
	}
	attrs[AttrOperationID] = a.operationID
	attrs[AttrSchemaVersion] = SchemaVersionV1
	if a.scenarioID != "" {
		attrs[AttrScenarioID] = a.scenarioID
	}
	if a.experimentArm != "" {
		attrs[AttrExperimentArm] = a.experimentArm
	}
	if a.edgeKind != "" {
		attrs[AttrEdgeKind] = a.edgeKind
	}
	return attrs
}

// TrySetSafeAttribute sets key=value on setter only if setter is non-nil, key is
// non-empty (not whitespace-only), and key is not sensitive. Returns true if set.
func TrySetSafeAttribute(setter SpanAttributeSetter, key, value string) bool {
	if setter == nil || strings.TrimSpace(key) == "" || IsSensitiveKey(key) {
		return false
	}
	setter.SetAttribute(key, value)
	return true
}

// ApplyAnnotation writes all safe attributes from ann onto setter in deterministic
// sorted key order. If setter or ann is nil, ApplyAnnotation is a no-op.
func ApplyAnnotation(setter SpanAttributeSetter, ann *OperationAnnotation) {
	if setter == nil || ann == nil {
		return
	}
	attrs := ann.ToAttributes()
	keys := make([]string, 0, len(attrs))
	for k := range attrs {
		keys = append(keys, k)
	}
	sort.Strings(keys)
	for _, k := range keys {
		TrySetSafeAttribute(setter, k, attrs[k])
	}
}
