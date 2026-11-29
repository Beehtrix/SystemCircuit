using System.Diagnostics;
using System.Text.Json.Serialization;

var builder = WebApplication.CreateBuilder(args);

if (string.IsNullOrWhiteSpace(Environment.GetEnvironmentVariable("ASPNETCORE_URLS")))
{
    builder.WebHost.UseUrls("http://127.0.0.1:8080");
}

builder.Services.AddSingleton(sp =>
{
    var config = sp.GetRequiredService<IConfiguration>();
    return OrderServiceOptions.FromConfiguration(config);
});
builder.Services.AddSingleton<OrderStore>();

var otlpOutputFile = builder.Configuration["SYNTHETIC_OTLP_FILE"];
OtlpJsonActivityExporter? configuredOtlpExporter = null;
if (!string.IsNullOrWhiteSpace(otlpOutputFile))
{
    configuredOtlpExporter = new OtlpJsonActivityExporter(outputFilePath: otlpOutputFile);
    builder.Services.AddSingleton(configuredOtlpExporter);
}

var app = builder.Build();

if (configuredOtlpExporter is not null)
{
    app.Lifetime.ApplicationStopping.Register(() => configuredOtlpExporter.FlushToFile());
}

app.MapGet("/health", () =>
    Results.Ok(new HealthResponse("ok", "synthetic-order", "csharp")));

app.MapPost("/orders", async (
    CreateOrderRequest request,
    HttpContext httpContext,
    OrderServiceOptions options,
    OrderStore store,
    CancellationToken ct) =>
{
    using var createActivity = OrderTelemetry.Source.StartActivity(
        "Order.Create",
        ActivityKind.Server,
        parentContext: default);
    createActivity?.SetTag(OrderTelemetry.OperationIdTag, "order.create");
    createActivity?.SetTag("order.item_count", request.Items?.Count ?? 0);
    createActivity?.SetTag("http.request.method", httpContext.Request.Method);
    OrderTelemetry.AttachScenarioId(createActivity, httpContext.Request.Headers);

    var validationResult = OrderDomain.ValidateAndPrice(request, options.BrokenParity);
    if (validationResult.Error is not null)
    {
        OrderTelemetry.RecordHttpOutcome(createActivity, validationResult.Error.StatusCode, validationResult.Error.Message);
        return Results.Json(
            new ErrorResponse(validationResult.Error.Message),
            statusCode: validationResult.Error.StatusCode);
    }

    var pricing = validationResult.Pricing!;
    var inventoryDelayMs = OrderDomain.ResolveDelayMs(
        httpContext.Request.Headers,
        OrderDomain.HeaderInventoryDelayMs,
        options.InventoryDelayMs);
    var paymentDelayMs = OrderDomain.ResolveDelayMs(
        httpContext.Request.Headers,
        OrderDomain.HeaderPaymentDelayMs,
        options.PaymentDelayMs);

    var inventoryTask = OrderDomain.CheckInventoryAsync(request.Items!, inventoryDelayMs, ct);
    var paymentTask = OrderDomain.AuthorizePaymentAsync(pricing.TotalCents, paymentDelayMs, ct);

    await Task.WhenAll(inventoryTask, paymentTask);

    var inventoryError = await inventoryTask;
    if (inventoryError is not null)
    {
        OrderTelemetry.RecordHttpOutcome(createActivity, inventoryError.StatusCode, inventoryError.Message);
        return Results.Json(
            new ErrorResponse(inventoryError.Message),
            statusCode: inventoryError.StatusCode);
    }

    var paymentError = await paymentTask;
    if (paymentError is not null)
    {
        OrderTelemetry.RecordHttpOutcome(createActivity, paymentError.StatusCode, paymentError.Message);
        return Results.Json(
            new ErrorResponse(paymentError.Message),
            statusCode: paymentError.StatusCode);
    }

    var order = store.Persist(request, pricing);
    OrderTelemetry.RecordHttpOutcome(createActivity, StatusCodes.Status201Created);
    return Results.Json(order, statusCode: StatusCodes.Status201Created);
});

app.MapGet("/orders/{id}", (string id, HttpContext httpContext, OrderStore store) =>
{
    using var getActivity = OrderTelemetry.Source.StartActivity(
        "Order.Get",
        ActivityKind.Server,
        parentContext: default);
    getActivity?.SetTag(OrderTelemetry.OperationIdTag, "order.get");
    getActivity?.SetTag("http.request.method", httpContext.Request.Method);
    OrderTelemetry.AttachScenarioId(getActivity, httpContext.Request.Headers);

    var order = store.Get(id);
    if (order is null)
    {
        OrderTelemetry.RecordHttpOutcome(getActivity, StatusCodes.Status404NotFound, "order not found");
        return Results.Json(
            new ErrorResponse("order not found"),
            statusCode: StatusCodes.Status404NotFound);
    }

    OrderTelemetry.RecordHttpOutcome(getActivity, StatusCodes.Status200OK);
    return Results.Ok(order);
});

app.Run();

public partial class Program;

public static class OrderTelemetry
{
    public const string SourceName = "SystemCircuit.SyntheticOrder";
    public const string OperationIdTag = "systemcircuit.operation.id";
    public const string ScenarioIdTag = "systemcircuit.scenario.id";
    public const string HeaderScenarioId = "X-SystemCircuit-Scenario-Id";

    public static readonly ActivitySource Source = new(SourceName);

    public static void AttachScenarioId(Activity? activity, IHeaderDictionary headers)
    {
        if (activity is null)
        {
            return;
        }

        if (headers.TryGetValue(HeaderScenarioId, out var values))
        {
            var scenarioId = values.ToString().Trim();
            if (!string.IsNullOrEmpty(scenarioId))
            {
                activity.SetTag(ScenarioIdTag, scenarioId);
            }
        }
    }

    public static void RecordHttpOutcome(Activity? activity, int statusCode, string? errorMessage = null)
    {
        if (activity is null)
        {
            return;
        }

        activity.SetTag("http.response.status_code", statusCode);
        if (statusCode >= 400)
        {
            activity.SetStatus(ActivityStatusCode.Error, errorMessage);
        }
        else
        {
            activity.SetStatus(ActivityStatusCode.Ok);
        }
    }
}

public sealed record OrderServiceOptions(
    bool BrokenParity,
    int InventoryDelayMs,
    int PaymentDelayMs)
{
    public static OrderServiceOptions FromConfiguration(IConfiguration configuration)
    {
        var brokenRaw = configuration["SYNTHETIC_BROKEN_PARITY"];
        var brokenParity = string.Equals(brokenRaw, "1", StringComparison.OrdinalIgnoreCase)
            || string.Equals(brokenRaw, "true", StringComparison.OrdinalIgnoreCase);

        var inventoryDelayMs = ClampDelay(ParseInt(configuration["SYNTHETIC_INVENTORY_DELAY_MS"]));
        var paymentDelayMs = ClampDelay(ParseInt(configuration["SYNTHETIC_PAYMENT_DELAY_MS"]));

        return new OrderServiceOptions(brokenParity, inventoryDelayMs, paymentDelayMs);
    }

    private static int ParseInt(string? raw)
        => int.TryParse(raw, out var value) && value > 0 ? value : 0;

    private static int ClampDelay(int ms)
        => Math.Clamp(ms, 0, OrderDomain.MaxSimulatedDelayMs);
}

public sealed record OrderItem(
    [property: JsonPropertyName("sku")] string Sku,
    [property: JsonPropertyName("quantity")] long Quantity,
    [property: JsonPropertyName("unit_price_cents")] long UnitPriceCents);

public sealed record CreateOrderRequest(
    [property: JsonPropertyName("customer_tier")] string? CustomerTier,
    [property: JsonPropertyName("items")] List<OrderItem>? Items);

public sealed record OrderResponse(
    [property: JsonPropertyName("order_id")] string OrderId,
    [property: JsonPropertyName("customer_tier")] string CustomerTier,
    [property: JsonPropertyName("items")] List<OrderItem> Items,
    [property: JsonPropertyName("subtotal_cents")] long SubtotalCents,
    [property: JsonPropertyName("discount_cents")] long DiscountCents,
    [property: JsonPropertyName("total_cents")] long TotalCents,
    [property: JsonPropertyName("status")] string Status,
    [property: JsonPropertyName("inventory_reserved")] bool InventoryReserved,
    [property: JsonPropertyName("payment_authorized")] bool PaymentAuthorized);

public sealed record HealthResponse(
    [property: JsonPropertyName("status")] string Status,
    [property: JsonPropertyName("service")] string Service,
    [property: JsonPropertyName("language")] string Language);

public sealed record ErrorResponse(
    [property: JsonPropertyName("error")] string Error);

public sealed record PricingSummary(
    long SubtotalCents,
    long DiscountCents,
    long TotalCents);

public sealed record DomainError(int StatusCode, string Message);

public sealed record ValidationOutcome(PricingSummary? Pricing, DomainError? Error);

public static class OrderDomain
{
    public const int MaxSimulatedDelayMs = 5_000;
    public const long MaxPaymentCents = 1_000_000;
    public const string OutOfStockSku = "OUT_OF_STOCK";
    public const string HeaderInventoryDelayMs = "X-Simulated-Inventory-Delay-Ms";
    public const string HeaderPaymentDelayMs = "X-Simulated-Payment-Delay-Ms";

    public static int ResolveDelayMs(IHeaderDictionary headers, string headerName, int fallbackMs)
    {
        if (headers.TryGetValue(headerName, out var values)
            && int.TryParse(values.ToString(), out var parsed)
            && parsed >= 0)
        {
            return Math.Clamp(parsed, 0, MaxSimulatedDelayMs);
        }

        return Math.Clamp(fallbackMs, 0, MaxSimulatedDelayMs);
    }

    public static ValidationOutcome ValidateAndPrice(CreateOrderRequest request, bool brokenParity)
    {
        using var activity = OrderTelemetry.Source.StartActivity("Order.Validate", ActivityKind.Internal);
        activity?.SetTag(OrderTelemetry.OperationIdTag, "order.validate");
        activity?.SetTag("order.item_count", request.Items?.Count ?? 0);

        long discountRate;
        switch (request.CustomerTier)
        {
            case "standard":
                discountRate = 0;
                break;
            case "gold":
                discountRate = brokenParity ? 5 : 10;
                break;
            case "vip":
                discountRate = 20;
                break;
            default:
                return new ValidationOutcome(
                    null,
                    new DomainError(
                        StatusCodes.Status400BadRequest,
                        "invalid customer_tier: must be standard, gold, or vip"));
        }

        if (request.Items is null || request.Items.Count == 0)
        {
            return new ValidationOutcome(
                null,
                new DomainError(StatusCodes.Status400BadRequest, "items must not be empty"));
        }

        long subtotalCents = 0;
        foreach (var item in request.Items)
        {
            if (string.IsNullOrWhiteSpace(item.Sku))
            {
                return new ValidationOutcome(
                    null,
                    new DomainError(StatusCodes.Status400BadRequest, "item sku must not be empty"));
            }

            if (item.Quantity <= 0)
            {
                return new ValidationOutcome(
                    null,
                    new DomainError(
                        StatusCodes.Status400BadRequest,
                        "item quantity must be greater than zero"));
            }

            if (item.UnitPriceCents <= 0)
            {
                return new ValidationOutcome(
                    null,
                    new DomainError(
                        StatusCodes.Status400BadRequest,
                        "item unit_price_cents must be greater than zero"));
            }

            try
            {
                var lineTotal = checked(item.Quantity * item.UnitPriceCents);
                subtotalCents = checked(subtotalCents + lineTotal);
            }
            catch (OverflowException)
            {
                return new ValidationOutcome(
                    null,
                    new DomainError(StatusCodes.Status400BadRequest, "order subtotal overflow"));
            }
        }

        long discountCents;
        try
        {
            discountCents = checked(subtotalCents * discountRate) / 100;
        }
        catch (OverflowException)
        {
            return new ValidationOutcome(
                null,
                new DomainError(StatusCodes.Status400BadRequest, "order discount overflow"));
        }

        var totalCents = subtotalCents - discountCents;
        activity?.SetStatus(ActivityStatusCode.Ok);
        return new ValidationOutcome(
            new PricingSummary(subtotalCents, discountCents, totalCents),
            null);
    }

    public static async Task<DomainError?> CheckInventoryAsync(
        List<OrderItem> items,
        int delayMs,
        CancellationToken ct)
    {
        using var activity = OrderTelemetry.Source.StartActivity("Inventory.Check", ActivityKind.Internal);
        activity?.SetTag(OrderTelemetry.OperationIdTag, "order.inventory");
        activity?.SetTag("order.item_count", items.Count);

        if (delayMs > 0)
        {
            await Task.Delay(delayMs, ct);
        }

        if (items.Any(item => string.Equals(item.Sku, OutOfStockSku, StringComparison.Ordinal)))
        {
            activity?.SetStatus(ActivityStatusCode.Error, "inventory unavailable for requested item");
            return new DomainError(
                StatusCodes.Status409Conflict,
                "inventory unavailable for requested item");
        }

        activity?.SetStatus(ActivityStatusCode.Ok);
        return null;
    }

    public static async Task<DomainError?> AuthorizePaymentAsync(
        long totalCents,
        int delayMs,
        CancellationToken ct)
    {
        using var activity = OrderTelemetry.Source.StartActivity("Payment.Authorize", ActivityKind.Internal);
        activity?.SetTag(OrderTelemetry.OperationIdTag, "order.payment");

        if (delayMs > 0)
        {
            await Task.Delay(delayMs, ct);
        }

        if (totalCents > MaxPaymentCents)
        {
            activity?.SetStatus(ActivityStatusCode.Error, "payment authorization declined: order total exceeds limit");
            return new DomainError(
                StatusCodes.Status402PaymentRequired,
                "payment authorization declined: order total exceeds limit");
        }

        activity?.SetStatus(ActivityStatusCode.Ok);
        return null;
    }
}

public sealed class OrderStore
{
    private readonly object _gate = new();
    private long _nextId = 1;
    private readonly Dictionary<string, OrderResponse> _orders = new(StringComparer.Ordinal);

    public OrderResponse Persist(CreateOrderRequest request, PricingSummary pricing)
    {
        using var activity = OrderTelemetry.Source.StartActivity("Order.Persist", ActivityKind.Internal);
        activity?.SetTag(OrderTelemetry.OperationIdTag, "order.persist");

        lock (_gate)
        {
            var orderId = $"ord-{_nextId:D6}";
            _nextId++;

            var order = new OrderResponse(
                OrderId: orderId,
                CustomerTier: request.CustomerTier!,
                Items: request.Items!.ToList(),
                SubtotalCents: pricing.SubtotalCents,
                DiscountCents: pricing.DiscountCents,
                TotalCents: pricing.TotalCents,
                Status: "confirmed",
                InventoryReserved: true,
                PaymentAuthorized: true);

            _orders[orderId] = order;
            activity?.SetStatus(ActivityStatusCode.Ok);
            return order;
        }
    }

    public OrderResponse? Get(string orderId)
    {
        lock (_gate)
        {
            return _orders.TryGetValue(orderId, out var order) ? order : null;
        }
    }
}
