package systemcircuit

import (
	"errors"
	"reflect"
	"testing"
)

type recordedAttr struct {
	key   string
	value string
}

type fakeSpan struct {
	attrs map[string]string
	order []recordedAttr
}

func newFakeSpan() *fakeSpan {
	return &fakeSpan{attrs: make(map[string]string)}
}

func (s *fakeSpan) SetAttribute(key, value string) {
	s.attrs[key] = value
	s.order = append(s.order, recordedAttr{key: key, value: value})
}

func TestCanonicalConstantsMatchContract(t *testing.T) {
	tests := []struct {
		name string
		got  string
		want string
	}{
		{"AttrOperationID", AttrOperationID, "systemcircuit.operation.id"},
		{"AttrScenarioID", AttrScenarioID, "systemcircuit.scenario.id"},
		{"AttrExperimentArm", AttrExperimentArm, "systemcircuit.experiment.arm"},
		{"AttrEdgeKind", AttrEdgeKind, "systemcircuit.edge.kind"},
		{"AttrSchemaVersion", AttrSchemaVersion, "systemcircuit.schema.version"},
		{"SchemaVersionV1", SchemaVersionV1, "1.0.0"},
	}

	for _, tc := range tests {
		if tc.got != tc.want {
			t.Errorf("%s = %q, want %q", tc.name, tc.got, tc.want)
		}
	}
}

func TestIsSensitiveKey(t *testing.T) {
	blocked := []string{
		// Exact canonical blocked tokens (all 9)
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
	}

	for _, key := range blocked {
		if !IsSensitiveKey(key) {
			t.Errorf("IsSensitiveKey(%q) = false, want true", key)
		}
	}

	safe := []string{
		"systemcircuit.operation.id",
		"systemcircuit.scenario.id",
		"http.request.method",
		"http.route",
		"http.response.status_code",
		"db.system",
		"db.operation.name",
		"retry.attempt",
		"",
	}

	for _, key := range safe {
		if IsSensitiveKey(key) {
			t.Errorf("IsSensitiveKey(%q) = true, want false", key)
		}
	}
}

func TestOperationAnnotationBuilderAndToAttributes(t *testing.T) {
	ann := NewOperationAnnotation("order.inventory").
		WithScenario("checkout-peak").
		WithExperimentArm("candidate").
		WithEdgeKind("calls")

	if err := ann.TryAddTag("http.request.method", "POST"); err != nil {
		t.Fatalf("TryAddTag safe key failed: %v", err)
	}
	if err := ann.TryAddTag("retry.attempt", "1"); err != nil {
		t.Fatalf("TryAddTag safe key failed: %v", err)
	}

	if ann.OperationID() != "order.inventory" {
		t.Errorf("OperationID() = %q, want %q", ann.OperationID(), "order.inventory")
	}
	if ann.ScenarioID() != "checkout-peak" {
		t.Errorf("ScenarioID() = %q, want %q", ann.ScenarioID(), "checkout-peak")
	}
	if ann.ExperimentArm() != "candidate" {
		t.Errorf("ExperimentArm() = %q, want %q", ann.ExperimentArm(), "candidate")
	}
	if ann.EdgeKind() != "calls" {
		t.Errorf("EdgeKind() = %q, want %q", ann.EdgeKind(), "calls")
	}

	want := map[string]string{
		AttrOperationID:       "order.inventory",
		AttrScenarioID:        "checkout-peak",
		AttrExperimentArm:     "candidate",
		AttrEdgeKind:          "calls",
		AttrSchemaVersion:     SchemaVersionV1,
		"http.request.method": "POST",
		"retry.attempt":       "1",
	}

	got := ann.ToAttributes()
	if !reflect.DeepEqual(got, want) {
		t.Errorf("ToAttributes() = %v, want %v", got, want)
	}
}

func TestOperationAnnotationRejectsSensitiveAndEmptyKeys(t *testing.T) {
	ann := NewOperationAnnotation("order.checkout")

	for _, empty := range []string{"", "   ", "\t\n"} {
		err := ann.TryAddTag(empty, "val")
		if !errors.Is(err, ErrEmptyAttributeKey) {
			t.Errorf("TryAddTag(%q) err = %v, want ErrEmptyAttributeKey", empty, err)
		}
	}

	sensitive := []string{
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
		"db.connection_string",
		"user_id",
		"auth.user_id",
		"body",
		"http.body",
		"payload",
		"event.payload",
	}

	for _, key := range sensitive {
		err := ann.TryAddTag(key, "redacted")
		if !errors.Is(err, ErrSensitiveAttributeKey) {
			t.Errorf("TryAddTag(%q) err = %v, want ErrSensitiveAttributeKey", key, err)
		}
	}

	if len(ann.ExtraTags()) != 0 {
		t.Errorf("expected no extra tags after rejections, got %v", ann.ExtraTags())
	}
}

func TestTrySetSafeAttribute(t *testing.T) {
	span := newFakeSpan()

	if !TrySetSafeAttribute(span, "http.request.method", "GET") {
		t.Error("TrySetSafeAttribute rejected safe key")
	}
	if span.attrs["http.request.method"] != "GET" {
		t.Errorf("span attribute = %q, want GET", span.attrs["http.request.method"])
	}

	rejected := []string{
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
	}
	for _, key := range rejected {
		if TrySetSafeAttribute(span, key, "redacted") {
			t.Errorf("TrySetSafeAttribute(%q) = true, want false", key)
		}
	}

	if len(span.attrs) != 1 {
		t.Errorf("expected only 1 safe attribute recorded, got %v", span.attrs)
	}

	if TrySetSafeAttribute(nil, "http.request.method", "GET") {
		t.Error("TrySetSafeAttribute with nil setter returned true, want false")
	}
}

func TestApplyAnnotation(t *testing.T) {
	ann := NewOperationAnnotation("order.payment").
		WithScenario("synthetic-order").
		WithExperimentArm("baseline").
		WithEdgeKind("awaits")
	if err := ann.TryAddTag("http.route", "/payments/authorize"); err != nil {
		t.Fatalf("unexpected error: %v", err)
	}

	span := newFakeSpan()
	ApplyAnnotation(span, ann)

	want := map[string]string{
		"http.route":      "/payments/authorize",
		AttrEdgeKind:      "awaits",
		AttrExperimentArm: "baseline",
		AttrOperationID:   "order.payment",
		AttrScenarioID:    "synthetic-order",
		AttrSchemaVersion: SchemaVersionV1,
	}
	if !reflect.DeepEqual(span.attrs, want) {
		t.Errorf("applied attrs = %v, want %v", span.attrs, want)
	}

	// Verify deterministic sorted application order.
	wantOrder := []string{
		"http.route",
		AttrEdgeKind,
		AttrExperimentArm,
		AttrOperationID,
		AttrScenarioID,
		AttrSchemaVersion,
	}
	if len(span.order) != len(wantOrder) {
		t.Fatalf("recorded %d attrs, want %d", len(span.order), len(wantOrder))
	}
	for i, wantKey := range wantOrder {
		if span.order[i].key != wantKey {
			t.Errorf("order[%d] = %q, want %q", i, span.order[i].key, wantKey)
		}
	}

	// Nil safety.
	ApplyAnnotation(nil, ann)
	ApplyAnnotation(span, nil)
}

func TestSpanAttributeSetterFuncAdapter(t *testing.T) {
	captured := make(map[string]string)
	setter := SpanAttributeSetterFunc(func(key, value string) {
		captured[key] = value
	})

	ann := NewOperationAnnotation("checkout.submit")
	ApplyAnnotation(setter, ann)

	if captured[AttrOperationID] != "checkout.submit" {
		t.Errorf("operation id = %q, want checkout.submit", captured[AttrOperationID])
	}
	if captured[AttrSchemaVersion] != SchemaVersionV1 {
		t.Errorf("schema version = %q, want %s", captured[AttrSchemaVersion], SchemaVersionV1)
	}
}
