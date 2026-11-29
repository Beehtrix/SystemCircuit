using System.Diagnostics;

namespace SystemCircuit.Sdk;

/// <summary>
/// Canonical OpenTelemetry / <see cref="Activity"/> attribute keys and sensitive-key guardrails
/// matching the Rust <c>systemcircuit-sdk</c> and <c>systemcircuit-contracts</c> v1 specification.
/// </summary>
public static class SystemCircuitAttributes
{
    /// <summary>Canonical attribute key for business operation identity.</summary>
    public const string OperationId = "systemcircuit.operation.id";

    /// <summary>Canonical attribute key for scenario identifier.</summary>
    public const string ScenarioId = "systemcircuit.scenario.id";

    /// <summary>Canonical attribute key for experiment arm (<c>baseline</c> or <c>candidate</c>).</summary>
    public const string ExperimentArm = "systemcircuit.experiment.arm";

    /// <summary>Canonical attribute key for causal edge kind metadata.</summary>
    public const string EdgeKind = "systemcircuit.edge.kind";

    /// <summary>Canonical attribute key for the SystemCircuit contract schema version.</summary>
    public const string SchemaVersion = "systemcircuit.schema.version";

    /// <summary>Version identifier for v1 SystemCircuit contracts.</summary>
    public const string SchemaVersionV1 = "1.0.0";

    /// <summary>
    /// Explicitly denied sensitive attribute key tokens per <c>SECURITY.md</c>.
    /// Any key whose lowercase form equals or contains one of these tokens is blocked.
    /// </summary>
    public static readonly IReadOnlyList<string> BlockedSensitiveKeys =
    [
        "authorization",
        "cookie",
        "password",
        "token",
        "secret",
        "connection_string",
        "user_id",
        "body",
        "payload",
    ];

    /// <summary>
    /// Returns <see langword="true"/> if <paramref name="key"/> matches any blocked sensitive
    /// attribute token (case-insensitive substring or exact match).
    /// </summary>
    public static bool IsSensitiveKey(string? key)
    {
        if (string.IsNullOrWhiteSpace(key))
        {
            return false;
        }

        string lower = key.ToLowerInvariant();
        foreach (string blocked in BlockedSensitiveKeys)
        {
            if (lower.Contains(blocked, StringComparison.Ordinal))
            {
                return true;
            }
        }

        return false;
    }
}

/// <summary>
/// Thin wrapper around <see cref="ActivitySource"/> that annotates started activities with
/// SystemCircuit canonical operation metadata and blocks sensitive tag keys.
/// </summary>
public sealed class SystemCircuitActivitySource : IDisposable
{
    private readonly ActivitySource _source;

    /// <summary>
    /// Creates a new <see cref="SystemCircuitActivitySource"/> with the specified source name and optional version.
    /// </summary>
    public SystemCircuitActivitySource(string name, string? version = SystemCircuitAttributes.SchemaVersionV1)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(name);
        _source = new ActivitySource(name, version);
    }

    /// <summary>Underlying <see cref="ActivitySource"/> instance.</summary>
    public ActivitySource InnerSource => _source;

    /// <summary>
    /// Starts an <see cref="Activity"/> annotated with canonical SystemCircuit operation attributes.
    /// Returns <see langword="null"/> if no <see cref="ActivityListener"/> is sampling this source.
    /// </summary>
    public Activity? StartOperation(
        string operationId,
        string? displayName = null,
        string? scenarioId = null,
        string? experimentArm = null,
        ActivityKind kind = ActivityKind.Internal)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(operationId);

        string activityName = string.IsNullOrWhiteSpace(displayName) ? operationId : displayName;
        Activity? activity = _source.StartActivity(activityName, kind);
        if (activity is null)
        {
            return null;
        }

        activity.SetTag(SystemCircuitAttributes.OperationId, operationId);
        activity.SetTag(SystemCircuitAttributes.SchemaVersion, SystemCircuitAttributes.SchemaVersionV1);

        if (!string.IsNullOrWhiteSpace(scenarioId))
        {
            activity.SetTag(SystemCircuitAttributes.ScenarioId, scenarioId);
        }

        if (!string.IsNullOrWhiteSpace(experimentArm))
        {
            activity.SetTag(SystemCircuitAttributes.ExperimentArm, experimentArm);
        }

        return activity;
    }

    /// <summary>
    /// Sets a tag on <paramref name="activity"/> only if <paramref name="key"/> is non-empty and
    /// does not match any blocked sensitive key token.
    /// </summary>
    /// <returns>
    /// <see langword="true"/> if the tag was accepted and set on a non-null activity;
    /// <see langword="false"/> if the activity is null, the key is empty/whitespace, or the key is sensitive.
    /// </returns>
    public static bool TrySetSafeTag(Activity? activity, string key, object? value)
    {
        if (activity is null || string.IsNullOrWhiteSpace(key))
        {
            return false;
        }

        if (SystemCircuitAttributes.IsSensitiveKey(key))
        {
            return false;
        }

        activity.SetTag(key, value);
        return true;
    }

    /// <inheritdoc />
    public void Dispose()
    {
        _source.Dispose();
    }
}
