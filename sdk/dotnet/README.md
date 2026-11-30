# SystemCircuit .NET SDK (`SystemCircuit.Sdk`)

Optional .NET helpers for canonical SystemCircuit operation annotations on `System.Diagnostics.ActivitySource` / OpenTelemetry .NET, using the shared attribute wire format (`systemcircuit.operation.id`, `systemcircuit.scenario.id`, `systemcircuit.experiment.arm`, `systemcircuit.edge.kind`, `systemcircuit.schema.version`) rather than native FFI.

Targets **.NET 10** (`net10.0`). The package is **not yet published to NuGet**; reference the project from source.

## Contents

- `SystemCircuitAttributes`: canonical attribute-name constants, `BlockedSensitiveKeys`, and `IsSensitiveKey(...)`.
- `SystemCircuitActivitySource`: wraps an `ActivitySource`; `StartOperation(operationId, displayName, scenarioId, experimentArm, kind)` starts an annotated `Activity` (returns `null` when no listener samples the source), and `TrySetSafeTag(activity, key, value)` refuses sensitive keys.

## Using from source

```bash
dotnet add <YourProject>.csproj reference sdk/dotnet/SystemCircuit.Sdk/SystemCircuit.Sdk.csproj
```

## Testing

```bash
dotnet test sdk/dotnet/SystemCircuit.Sdk.sln --configuration Release
```

The synthetic C# reference application in `examples/synthetic-order-csharp/` shows the same canonical attributes applied directly with `System.Diagnostics.ActivitySource`.
