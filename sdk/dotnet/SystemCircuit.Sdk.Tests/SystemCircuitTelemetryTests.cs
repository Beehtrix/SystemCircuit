using System.Diagnostics;
using Xunit;

namespace SystemCircuit.Sdk.Tests;

public sealed class SystemCircuitTelemetryTests
{
    [Fact]
    public void CanonicalConstants_MatchRustSdkContract()
    {
        Assert.Equal("systemcircuit.operation.id", SystemCircuitAttributes.OperationId);
        Assert.Equal("systemcircuit.scenario.id", SystemCircuitAttributes.ScenarioId);
        Assert.Equal("systemcircuit.experiment.arm", SystemCircuitAttributes.ExperimentArm);
        Assert.Equal("systemcircuit.edge.kind", SystemCircuitAttributes.EdgeKind);
        Assert.Equal("systemcircuit.schema.version", SystemCircuitAttributes.SchemaVersion);
        Assert.Equal("1.0.0", SystemCircuitAttributes.SchemaVersionV1);
    }

    [Fact]
    public void StartOperation_AttachesCanonicalTags()
    {
        const string sourceName = "SystemCircuit.Sdk.Tests.Canonical";
        using var listener = new ActivityListener
        {
            ShouldListenTo = source => source.Name == sourceName,
            Sample = (ref ActivityCreationOptions<ActivityContext> _) => ActivitySamplingResult.AllDataAndRecorded,
        };
        ActivitySource.AddActivityListener(listener);

        using var source = new SystemCircuitActivitySource(sourceName);
        using Activity? activity = source.StartOperation(
            operationId: "order.inventory",
            displayName: "Inventory.Check",
            scenarioId: "checkout-peak",
            experimentArm: "candidate",
            kind: ActivityKind.Client);

        Assert.NotNull(activity);
        Assert.Equal("Inventory.Check", activity!.DisplayName);
        Assert.Equal(ActivityKind.Client, activity.Kind);
        Assert.Equal("order.inventory", activity.GetTagItem(SystemCircuitAttributes.OperationId));
        Assert.Equal("checkout-peak", activity.GetTagItem(SystemCircuitAttributes.ScenarioId));
        Assert.Equal("candidate", activity.GetTagItem(SystemCircuitAttributes.ExperimentArm));
        Assert.Equal("1.0.0", activity.GetTagItem(SystemCircuitAttributes.SchemaVersion));
    }

    [Theory]
    [InlineData("authorization")]
    [InlineData("Authorization")]
    [InlineData("cookie")]
    [InlineData("Set-Cookie")]
    [InlineData("password")]
    [InlineData("db.password")]
    [InlineData("token")]
    [InlineData("x-api-token")]
    [InlineData("secret")]
    [InlineData("client_secret")]
    [InlineData("connection_string")]
    [InlineData("user_id")]
    [InlineData("body")]
    [InlineData("http.request.body")]
    [InlineData("payload")]
    public void TrySetSafeTag_BlocksSensitiveKeys(string sensitiveKey)
    {
        const string sourceName = "SystemCircuit.Sdk.Tests.Sensitive";
        using var listener = new ActivityListener
        {
            ShouldListenTo = source => source.Name == sourceName,
            Sample = (ref ActivityCreationOptions<ActivityContext> _) => ActivitySamplingResult.AllDataAndRecorded,
        };
        ActivitySource.AddActivityListener(listener);

        using var source = new SystemCircuitActivitySource(sourceName);
        using Activity? activity = source.StartOperation("order.checkout");

        Assert.NotNull(activity);
        bool accepted = SystemCircuitActivitySource.TrySetSafeTag(activity, sensitiveKey, "super-secret-value");

        Assert.False(accepted);
        Assert.Null(activity!.GetTagItem(sensitiveKey));
    }

    [Fact]
    public void TrySetSafeTag_AllowsSafeTags_AndRejectsNullOrBlank()
    {
        const string sourceName = "SystemCircuit.Sdk.Tests.Safe";
        using var listener = new ActivityListener
        {
            ShouldListenTo = source => source.Name == sourceName,
            Sample = (ref ActivityCreationOptions<ActivityContext> _) => ActivitySamplingResult.AllDataAndRecorded,
        };
        ActivitySource.AddActivityListener(listener);

        using var source = new SystemCircuitActivitySource(sourceName);
        using Activity? activity = source.StartOperation("order.payment");

        Assert.NotNull(activity);
        Assert.True(SystemCircuitActivitySource.TrySetSafeTag(activity, "http.request.method", "POST"));
        Assert.Equal("POST", activity!.GetTagItem("http.request.method"));

        Assert.False(SystemCircuitActivitySource.TrySetSafeTag(activity, "   ", "value"));
        Assert.False(SystemCircuitActivitySource.TrySetSafeTag(null, "http.route", "/orders"));
    }
}
