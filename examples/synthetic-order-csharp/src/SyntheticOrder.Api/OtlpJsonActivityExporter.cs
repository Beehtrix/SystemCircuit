using System.Collections.Concurrent;
using System.Diagnostics;
using System.Globalization;
using System.Text.Json;
using System.Text.Json.Serialization;

public sealed class OtlpJsonActivityExporter : IDisposable
{
    private static readonly JsonSerializerOptions PrettyJsonOptions = new()
    {
        WriteIndented = true,
        DefaultIgnoreCondition = JsonIgnoreCondition.WhenWritingNull
    };

    private static readonly JsonSerializerOptions CompactJsonOptions = new()
    {
        WriteIndented = false,
        DefaultIgnoreCondition = JsonIgnoreCondition.WhenWritingNull
    };

    private readonly string? _outputFilePath;
    private readonly string _serviceName;
    private readonly string _scopeName;
    private readonly string _scopeVersion;
    private readonly ConcurrentQueue<OtlpSpan> _spans = new();
    private readonly ActivityListener _listener;
    private int _disposed;

    public OtlpJsonActivityExporter(
        string? outputFilePath = null,
        string serviceName = "synthetic-order",
        string scopeName = OrderTelemetry.SourceName,
        string scopeVersion = "1.0.0")
    {
        _outputFilePath = string.IsNullOrWhiteSpace(outputFilePath) ? null : outputFilePath;
        _serviceName = serviceName;
        _scopeName = scopeName;
        _scopeVersion = scopeVersion;

        _listener = new ActivityListener
        {
            ShouldListenTo = source => string.Equals(source.Name, _scopeName, StringComparison.Ordinal),
            Sample = (ref ActivityCreationOptions<ActivityContext> _) => ActivitySamplingResult.AllDataAndRecorded,
            SampleUsingParentId = (ref ActivityCreationOptions<string> _) => ActivitySamplingResult.AllDataAndRecorded,
            ActivityStopped = OnActivityStopped
        };

        ActivitySource.AddActivityListener(_listener);
    }

    public int CapturedSpanCount => _spans.Count;

    public OtlpExportTraceServiceRequest BuildRequest()
    {
        var snapshot = _spans.ToList();
        var capturedSpanIds = snapshot
            .Select(static s => s.SpanId)
            .ToHashSet(StringComparer.Ordinal);

        var orderedSpans = snapshot
            .Select(span => string.IsNullOrEmpty(span.ParentSpanId) || capturedSpanIds.Contains(span.ParentSpanId)
                ? span
                : span with { ParentSpanId = string.Empty })
            .OrderBy(static span => ulong.Parse(span.StartTimeUnixNano, CultureInfo.InvariantCulture))
            .ThenBy(static span => span.SpanId, StringComparer.Ordinal)
            .ToList();

        var resourceAttributes = new List<OtlpKeyValue>
        {
            OtlpKeyValue.String("service.name", _serviceName),
            OtlpKeyValue.String("telemetry.sdk.language", "csharp"),
            OtlpKeyValue.String("telemetry.sdk.name", "System.Diagnostics.ActivitySource")
        };

        return new OtlpExportTraceServiceRequest(
            ResourceSpans:
            [
                new OtlpResourceSpans(
                    Resource: new OtlpResource(resourceAttributes),
                    ScopeSpans:
                    [
                        new OtlpScopeSpans(
                            Scope: new OtlpInstrumentationScope(_scopeName, _scopeVersion),
                            Spans: orderedSpans)
                    ])
            ]);
    }

    public string ToJson(bool indented = true)
    {
        var request = BuildRequest();
        return JsonSerializer.Serialize(request, indented ? PrettyJsonOptions : CompactJsonOptions);
    }

    public void FlushToFile(string? pathOverride = null)
    {
        var targetPath = string.IsNullOrWhiteSpace(pathOverride) ? _outputFilePath : pathOverride;
        if (string.IsNullOrWhiteSpace(targetPath))
        {
            return;
        }

        var directory = Path.GetDirectoryName(targetPath);
        if (!string.IsNullOrWhiteSpace(directory))
        {
            Directory.CreateDirectory(directory);
        }

        File.WriteAllText(targetPath, ToJson(indented: true));
    }

    public void Dispose()
    {
        if (Interlocked.Exchange(ref _disposed, 1) != 0)
        {
            return;
        }

        _listener.Dispose();
        FlushToFile();
    }

    private void OnActivityStopped(Activity activity)
    {
        var startTicks = Math.Max(0L, (activity.StartTimeUtc.ToUniversalTime() - DateTime.UnixEpoch).Ticks);
        var durationTicks = Math.Max(0L, activity.Duration.Ticks);

        var startUnixNano = (ulong)startTicks * 100UL;
        var endUnixNano = startUnixNano + ((ulong)durationTicks * 100UL);

        var parentSpanId = activity.ParentSpanId == default
            ? string.Empty
            : activity.ParentSpanId.ToString();

        var attributes = new List<OtlpKeyValue>();
        foreach (var tag in activity.TagObjects)
        {
            if (tag.Value is null)
            {
                continue;
            }

            attributes.Add(ConvertTag(tag.Key, tag.Value));
        }

        var statusCode = activity.Status switch
        {
            ActivityStatusCode.Ok => 1,
            ActivityStatusCode.Error => 2,
            _ => 0
        };

        var status = new OtlpStatus(
            Code: statusCode,
            Message: string.IsNullOrEmpty(activity.StatusDescription) ? null : activity.StatusDescription);

        var span = new OtlpSpan(
            TraceId: activity.TraceId.ToString(),
            SpanId: activity.SpanId.ToString(),
            ParentSpanId: parentSpanId,
            Name: activity.DisplayName,
            Kind: MapSpanKind(activity.Kind),
            StartTimeUnixNano: startUnixNano.ToString(CultureInfo.InvariantCulture),
            EndTimeUnixNano: endUnixNano.ToString(CultureInfo.InvariantCulture),
            Attributes: attributes,
            Status: status);

        _spans.Enqueue(span);
    }

    private static int MapSpanKind(ActivityKind kind) => kind switch
    {
        ActivityKind.Internal => 1,
        ActivityKind.Server => 2,
        ActivityKind.Client => 3,
        ActivityKind.Producer => 4,
        ActivityKind.Consumer => 5,
        _ => 0
    };

    private static OtlpKeyValue ConvertTag(string key, object value) => value switch
    {
        string s => OtlpKeyValue.String(key, s),
        bool b => OtlpKeyValue.Bool(key, b),
        int i => OtlpKeyValue.Int(key, i),
        long l => OtlpKeyValue.Int(key, l),
        short s => OtlpKeyValue.Int(key, s),
        byte b => OtlpKeyValue.Int(key, b),
        double d => OtlpKeyValue.Double(key, d),
        float f => OtlpKeyValue.Double(key, f),
        _ => OtlpKeyValue.String(key, Convert.ToString(value, CultureInfo.InvariantCulture) ?? string.Empty)
    };
}

public sealed record OtlpExportTraceServiceRequest(
    [property: JsonPropertyName("resourceSpans")] List<OtlpResourceSpans> ResourceSpans);

public sealed record OtlpResourceSpans(
    [property: JsonPropertyName("resource")] OtlpResource Resource,
    [property: JsonPropertyName("scopeSpans")] List<OtlpScopeSpans> ScopeSpans);

public sealed record OtlpResource(
    [property: JsonPropertyName("attributes")] List<OtlpKeyValue> Attributes);

public sealed record OtlpScopeSpans(
    [property: JsonPropertyName("scope")] OtlpInstrumentationScope Scope,
    [property: JsonPropertyName("spans")] List<OtlpSpan> Spans);

public sealed record OtlpInstrumentationScope(
    [property: JsonPropertyName("name")] string Name,
    [property: JsonPropertyName("version")] string Version);

public sealed record OtlpSpan(
    [property: JsonPropertyName("traceId")] string TraceId,
    [property: JsonPropertyName("spanId")] string SpanId,
    [property: JsonPropertyName("parentSpanId")] string ParentSpanId,
    [property: JsonPropertyName("name")] string Name,
    [property: JsonPropertyName("kind")] int Kind,
    [property: JsonPropertyName("startTimeUnixNano")] string StartTimeUnixNano,
    [property: JsonPropertyName("endTimeUnixNano")] string EndTimeUnixNano,
    [property: JsonPropertyName("attributes")] List<OtlpKeyValue> Attributes,
    [property: JsonPropertyName("status")] OtlpStatus Status);

public sealed record OtlpKeyValue(
    [property: JsonPropertyName("key")] string Key,
    [property: JsonPropertyName("value")] OtlpAnyValue Value)
{
    public static OtlpKeyValue String(string key, string value)
        => new(key, new OtlpAnyValue(StringValue: value));

    public static OtlpKeyValue Int(string key, long value)
        => new(key, new OtlpAnyValue(IntValue: value.ToString(CultureInfo.InvariantCulture)));

    public static OtlpKeyValue Bool(string key, bool value)
        => new(key, new OtlpAnyValue(BoolValue: value));

    public static OtlpKeyValue Double(string key, double value)
        => new(key, new OtlpAnyValue(DoubleValue: value));
}

public sealed record OtlpAnyValue(
    [property: JsonPropertyName("stringValue")] string? StringValue = null,
    [property: JsonPropertyName("intValue")] string? IntValue = null,
    [property: JsonPropertyName("boolValue")] bool? BoolValue = null,
    [property: JsonPropertyName("doubleValue")] double? DoubleValue = null);

public sealed record OtlpStatus(
    [property: JsonPropertyName("code")] int Code,
    [property: JsonPropertyName("message")] string? Message = null);
