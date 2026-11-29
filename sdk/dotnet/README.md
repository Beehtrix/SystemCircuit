# .NET SDK Helpers (Deferred to M1+)

This directory will house optional .NET `System.Diagnostics.ActivitySource` and OpenTelemetry annotation helpers (`systemcircuit.operation.id`, `systemcircuit.scenario.id`, `systemcircuit.experiment.arm`) using the shared wire format rather than native FFI.

For M0, the synthetic C# reference application in `examples/synthetic-order-csharp/` directly uses `System.Diagnostics.ActivitySource` to demonstrate zero-lock-in canonical instrumentation.
