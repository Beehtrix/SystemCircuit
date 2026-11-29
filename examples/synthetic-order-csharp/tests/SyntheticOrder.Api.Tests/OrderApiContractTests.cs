using System.Collections.Concurrent;
using System.Diagnostics;
using System.Net;
using System.Net.Http.Json;
using System.Text;
using System.Text.Json;
using System.Text.Json.Serialization;
using Microsoft.AspNetCore.Hosting;
using Microsoft.AspNetCore.Mvc.Testing;
using Xunit;

namespace SyntheticOrder.Api.Tests;

public sealed class OrderApiContractTests
{
    private static readonly JsonSerializerOptions JsonOptions = new()
    {
        PropertyNameCaseInsensitive = true
    };

    private static string FindFixturesDir()
    {
        var dir = new DirectoryInfo(AppContext.BaseDirectory);
        while (dir is not null)
        {
            var candidate = Path.Combine(dir.FullName, "fixtures", "migration");
            if (Directory.Exists(candidate))
            {
                return candidate;
            }

            dir = dir.Parent;
        }

        throw new DirectoryNotFoundException("Could not locate fixtures/migration directory.");
    }

    private static ContractFixture LoadContractFixture()
    {
        var path = Path.Combine(FindFixturesDir(), "order-api-contract.v1.json");
        var json = File.ReadAllText(path);
        return JsonSerializer.Deserialize<ContractFixture>(json, JsonOptions)
            ?? throw new InvalidOperationException("Failed to deserialize contract fixture.");
    }

    private static WebApplicationFactory<Program> CreateFactory(
        bool brokenParity = false,
        int inventoryDelayMs = 0,
        int paymentDelayMs = 0)
    {
        return new WebApplicationFactory<Program>().WithWebHostBuilder(builder =>
        {
            builder.UseSetting("SYNTHETIC_BROKEN_PARITY", brokenParity ? "1" : "0");
            builder.UseSetting("SYNTHETIC_INVENTORY_DELAY_MS", inventoryDelayMs.ToString());
            builder.UseSetting("SYNTHETIC_PAYMENT_DELAY_MS", paymentDelayMs.ToString());
        });
    }

    private static async Task<string?> EvaluateVectorAsync(HttpClient client, GoldenVector vector)
    {
        using var req = new HttpRequestMessage(new HttpMethod(vector.Method), vector.Path);
        if (vector.RequestBody.HasValue)
        {
            req.Content = new StringContent(
                vector.RequestBody.Value.GetRawText(),
                Encoding.UTF8,
                "application/json");
        }

        using var resp = await client.SendAsync(req);
        var rawBody = await resp.Content.ReadAsStringAsync();

        if ((int)resp.StatusCode != vector.ExpectedStatus)
        {
            return $"{vector.Id}: expected status {vector.ExpectedStatus}, got {(int)resp.StatusCode} ({rawBody})";
        }

        if (vector.ExpectedOrder is not null)
        {
            var actual = JsonSerializer.Deserialize<OrderResponse>(rawBody, JsonOptions);
            if (actual is null)
            {
                return $"{vector.Id}: failed to deserialize order response";
            }

            if (!actual.OrderId.StartsWith("ord-", StringComparison.Ordinal))
            {
                return $"{vector.Id}: unexpected order_id '{actual.OrderId}'";
            }

            var expected = vector.ExpectedOrder;
            if (actual.CustomerTier != expected.CustomerTier)
            {
                return $"{vector.Id}: customer_tier mismatch";
            }

            if (!actual.Items.SequenceEqual(expected.Items))
            {
                return $"{vector.Id}: items mismatch";
            }

            if (actual.SubtotalCents != expected.SubtotalCents)
            {
                return $"{vector.Id}: subtotal_cents expected {expected.SubtotalCents}, got {actual.SubtotalCents}";
            }

            if (actual.DiscountCents != expected.DiscountCents)
            {
                return $"{vector.Id}: discount_cents expected {expected.DiscountCents}, got {actual.DiscountCents}";
            }

            if (actual.TotalCents != expected.TotalCents)
            {
                return $"{vector.Id}: total_cents expected {expected.TotalCents}, got {actual.TotalCents}";
            }

            if (actual.Status != expected.Status)
            {
                return $"{vector.Id}: status mismatch";
            }

            if (actual.InventoryReserved != expected.InventoryReserved)
            {
                return $"{vector.Id}: inventory_reserved mismatch";
            }

            if (actual.PaymentAuthorized != expected.PaymentAuthorized)
            {
                return $"{vector.Id}: payment_authorized mismatch";
            }

            if (vector.VerifyGetAfterCreate)
            {
                using var getResp = await client.GetAsync($"/orders/{actual.OrderId}");
                if (getResp.StatusCode != HttpStatusCode.OK)
                {
                    return $"{vector.Id}: GET /orders/{actual.OrderId} returned {(int)getResp.StatusCode}";
                }

                var fetched = await getResp.Content.ReadFromJsonAsync<OrderResponse>(JsonOptions);
                if (fetched is null
                    || fetched.OrderId != actual.OrderId
                    || fetched.TotalCents != actual.TotalCents
                    || !fetched.Items.SequenceEqual(actual.Items))
                {
                    return $"{vector.Id}: GET order did not match created order";
                }
            }
        }

        if (!string.IsNullOrEmpty(vector.ExpectedErrorContains))
        {
            var err = JsonSerializer.Deserialize<ErrorResponse>(rawBody, JsonOptions);
            if (err is null
                || !err.Error.Contains(vector.ExpectedErrorContains, StringComparison.OrdinalIgnoreCase))
            {
                return $"{vector.Id}: expected error containing '{vector.ExpectedErrorContains}', got '{err?.Error}'";
            }
        }

        if (!string.IsNullOrEmpty(vector.ExpectedErrorExact))
        {
            var err = JsonSerializer.Deserialize<ErrorResponse>(rawBody, JsonOptions);
            if (err is null || err.Error != vector.ExpectedErrorExact)
            {
                return $"{vector.Id}: expected exact error '{vector.ExpectedErrorExact}', got '{err?.Error}'";
            }
        }

        return null;
    }

    [Fact]
    public async Task HealthEndpoint_MatchesContract()
    {
        var fixture = LoadContractFixture();
        using var factory = CreateFactory();
        using var client = factory.CreateClient();

        using var resp = await client.GetAsync(fixture.HealthCheck.Path);
        Assert.Equal(fixture.HealthCheck.ExpectedStatus, (int)resp.StatusCode);

        var health = await resp.Content.ReadFromJsonAsync<HealthResponse>(JsonOptions);
        Assert.NotNull(health);
        Assert.Equal(fixture.HealthCheck.ExpectedFields.Status, health.Status);
        Assert.Equal(fixture.HealthCheck.ExpectedFields.Service, health.Service);
        Assert.Equal("csharp", health.Language);
        Assert.Contains(health.Language, fixture.HealthCheck.AllowedLanguages);
    }

    [Fact]
    public async Task GoldenVectors_PassInNormalMode()
    {
        var fixture = LoadContractFixture();
        using var factory = CreateFactory(brokenParity: false);
        using var client = factory.CreateClient();

        foreach (var vector in fixture.Vectors)
        {
            var failure = await EvaluateVectorAsync(client, vector);
            Assert.Null(failure);
        }
    }

    [Fact]
    public async Task BrokenParityMode_FailsExpectedGoldenVectors()
    {
        var fixture = LoadContractFixture();
        using var factory = CreateFactory(brokenParity: true);
        using var client = factory.CreateClient();

        var failingIds = new List<string>();
        foreach (var vector in fixture.Vectors)
        {
            var failure = await EvaluateVectorAsync(client, vector);
            if (failure is not null)
            {
                failingIds.Add(vector.Id);
            }
        }

        Assert.Equal(fixture.BrokenParityExpectation.ExpectedFailingVectorIds, failingIds);
    }

    [Fact]
    public async Task ParallelInventoryAndPayment_ExecuteConcurrently()
    {
        using var factory = CreateFactory(inventoryDelayMs: 120, paymentDelayMs: 120);
        using var client = factory.CreateClient();

        var payload = new CreateOrderRequest(
            CustomerTier: "standard",
            Items: [new OrderItem("WIDGET-001", 1, 1000)]);

        var sw = Stopwatch.StartNew();
        using var resp = await client.PostAsJsonAsync("/orders", payload);
        sw.Stop();

        Assert.Equal(HttpStatusCode.Created, resp.StatusCode);
        Assert.InRange(sw.ElapsedMilliseconds, 100, 230);
    }

    [Fact]
    public async Task ActivitySource_EmitsCanonicalOperationIds_WithoutSensitivePayloads()
    {
        var captured = new ConcurrentBag<Activity>();
        using var listener = new ActivityListener
        {
            ShouldListenTo = source => source.Name == OrderTelemetry.SourceName,
            Sample = (ref ActivityCreationOptions<ActivityContext> _) => ActivitySamplingResult.AllDataAndRecorded,
            ActivityStopped = activity => captured.Add(activity)
        };
        ActivitySource.AddActivityListener(listener);

        using var factory = CreateFactory();
        using var client = factory.CreateClient();

        const string secretSku = "SENSITIVE-SKU-12345";
        var payload = new CreateOrderRequest(
            CustomerTier: "gold",
            Items: [new OrderItem(secretSku, 2, 1500)]);

        using var createResp = await client.PostAsJsonAsync("/orders", payload);
        Assert.Equal(HttpStatusCode.Created, createResp.StatusCode);
        var created = await createResp.Content.ReadFromJsonAsync<OrderResponse>(JsonOptions);
        Assert.NotNull(created);

        using var getResp = await client.GetAsync($"/orders/{created.OrderId}");
        Assert.Equal(HttpStatusCode.OK, getResp.StatusCode);

        var opIds = captured
            .Select(a => a.GetTagItem(OrderTelemetry.OperationIdTag)?.ToString())
            .Where(v => !string.IsNullOrEmpty(v))
            .ToHashSet(StringComparer.Ordinal);

        Assert.Contains("order.create", opIds);
        Assert.Contains("order.validate", opIds);
        Assert.Contains("order.inventory", opIds);
        Assert.Contains("order.payment", opIds);
        Assert.Contains("order.persist", opIds);
        Assert.Contains("order.get", opIds);

        foreach (var activity in captured)
        {
            foreach (var tag in activity.TagObjects)
            {
                var valueText = tag.Value?.ToString() ?? string.Empty;
                Assert.DoesNotContain(secretSku, valueText, StringComparison.OrdinalIgnoreCase);
            }
        }
    }

    private sealed record ContractFixture(
        [property: JsonPropertyName("health_check")] HealthCheckSpec HealthCheck,
        [property: JsonPropertyName("vectors")] List<GoldenVector> Vectors,
        [property: JsonPropertyName("broken_parity_expectation")] BrokenParityExpectation BrokenParityExpectation);

    private sealed record HealthCheckSpec(
        [property: JsonPropertyName("path")] string Path,
        [property: JsonPropertyName("expected_status")] int ExpectedStatus,
        [property: JsonPropertyName("expected_fields")] ExpectedHealthFields ExpectedFields,
        [property: JsonPropertyName("allowed_languages")] List<string> AllowedLanguages);

    private sealed record ExpectedHealthFields(
        [property: JsonPropertyName("status")] string Status,
        [property: JsonPropertyName("service")] string Service);

    private sealed record GoldenVector(
        [property: JsonPropertyName("id")] string Id,
        [property: JsonPropertyName("method")] string Method,
        [property: JsonPropertyName("path")] string Path,
        [property: JsonPropertyName("request_body")] JsonElement? RequestBody,
        [property: JsonPropertyName("expected_status")] int ExpectedStatus,
        [property: JsonPropertyName("expected_order")] ExpectedOrder? ExpectedOrder,
        [property: JsonPropertyName("expected_error_contains")] string? ExpectedErrorContains,
        [property: JsonPropertyName("expected_error_exact")] string? ExpectedErrorExact,
        [property: JsonPropertyName("verify_get_after_create")] bool VerifyGetAfterCreate);

    private sealed record ExpectedOrder(
        [property: JsonPropertyName("customer_tier")] string CustomerTier,
        [property: JsonPropertyName("items")] List<OrderItem> Items,
        [property: JsonPropertyName("subtotal_cents")] long SubtotalCents,
        [property: JsonPropertyName("discount_cents")] long DiscountCents,
        [property: JsonPropertyName("total_cents")] long TotalCents,
        [property: JsonPropertyName("status")] string Status,
        [property: JsonPropertyName("inventory_reserved")] bool InventoryReserved,
        [property: JsonPropertyName("payment_authorized")] bool PaymentAuthorized);

    private sealed record BrokenParityExpectation(
        [property: JsonPropertyName("expected_failing_vector_ids")] List<string> ExpectedFailingVectorIds);
}
