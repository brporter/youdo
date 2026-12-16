# Application telemetry

Configure an OTLP/HTTP endpoint in the runtime environment.
The youdo_telemetry_heartbeat_seconds gauge reports the application heartbeat. The application can also export traces. Keep request IDs in traces and out of metric labels.

Document instrument names, units and labels here when changing telemetry. Keep labels bounded and avoid personal data.
