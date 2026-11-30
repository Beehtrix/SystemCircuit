/**
 * Safe URL-encoded deep-link builders for correlating SystemCircuit execution
 * graphs with raw logs/traces in external observability platforms.
 *
 * Security invariants:
 * - Only `http:` and `https:` base URLs are accepted; `javascript:`, `data:`,
 *   `vbscript:`, `file:`, and embedded credentials are strictly rejected.
 * - All trace/span identifiers are strictly encoded via `encodeURIComponent`.
 */

export type LogPlatformId =
  | "datadog"
  | "elastic"
  | "grafana"
  | "chronicle"
  | "newrelic"
  | "kusto"
  | "splunk";

export interface LogPlatformSpec {
  id: LogPlatformId;
  label: string;
  shortName: string;
  defaultBaseUrl: string;
  placeholder: string;
}

export const LOG_PLATFORMS: readonly LogPlatformSpec[] = [
  {
    id: "datadog",
    label: "Datadog Logs",
    shortName: "Datadog",
    defaultBaseUrl: "https://app.datadoghq.com",
    placeholder: "https://app.datadoghq.com",
  },
  {
    id: "elastic",
    label: "Elastic / Kibana",
    shortName: "Kibana",
    defaultBaseUrl: "https://kibana.example.internal",
    placeholder: "https://kibana.example.internal",
  },
  {
    id: "grafana",
    label: "Grafana Explore",
    shortName: "Grafana",
    defaultBaseUrl: "https://grafana.example.internal",
    placeholder: "https://grafana.example.internal",
  },
  {
    id: "chronicle",
    label: "Google Chronicle",
    shortName: "Chronicle",
    defaultBaseUrl: "https://chronicle.example.internal",
    placeholder: "https://chronicle.example.internal",
  },
  {
    id: "newrelic",
    label: "New Relic Logs",
    shortName: "New Relic",
    defaultBaseUrl: "https://one.newrelic.com",
    placeholder: "https://one.newrelic.com",
  },
  {
    id: "kusto",
    label: "Azure Kusto (ADX)",
    shortName: "Kusto",
    defaultBaseUrl: "https://dataexplorer.azure.com",
    placeholder: "https://dataexplorer.azure.com",
  },
  {
    id: "splunk",
    label: "Splunk Search",
    shortName: "Splunk",
    defaultBaseUrl: "https://splunk.example.internal",
    placeholder: "https://splunk.example.internal",
  },
] as const;

export function getLogPlatformSpec(platform: LogPlatformId): LogPlatformSpec {
  const found = LOG_PLATFORMS.find((p) => p.id === platform);
  return found ?? LOG_PLATFORMS[0]!;
}

export interface SafeLogLinkResult {
  url: string | null;
  error: string | null;
}

/**
 * Validates and normalizes an external platform base URL.
 * Rejects `javascript:`, `data:`, `file:`, non-http(s) schemes, control
 * characters, and embedded userinfo credentials.
 */
export function sanitizeBaseUrl(rawBaseUrl: string): {
  baseUrl: string | null;
  error: string | null;
} {
  const trimmed = rawBaseUrl.trim();
  if (!trimmed) {
    return { baseUrl: null, error: "Base URL is required." };
  }
  if (/[\u0000-\u001f\u007f\s]/.test(trimmed)) {
    return {
      baseUrl: null,
      error: "Base URL must not contain whitespace or control characters.",
    };
  }

  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    return {
      baseUrl: null,
      error: "Invalid base URL. Provide a valid https:// (or http://) URL.",
    };
  }

  if (parsed.protocol !== "https:" && parsed.protocol !== "http:") {
    return {
      baseUrl: null,
      error: `Unsafe URL scheme "${parsed.protocol}" rejected. Only https:// or http:// URLs are permitted.`,
    };
  }

  if (parsed.username || parsed.password) {
    return {
      baseUrl: null,
      error: "Base URL must not include embedded credentials.",
    };
  }

  const normalizedPath = parsed.pathname.replace(/\/+$/, "");
  return {
    baseUrl: `${parsed.origin}${normalizedPath}`,
    error: null,
  };
}

/**
 * Builds a safe, URL-encoded deep-link URL to inspect raw logs/traces for
 * `traceId` (and optional `spanId`) in the selected external platform.
 */
export function buildExternalLogUrl(
  platform: LogPlatformId,
  rawBaseUrl: string,
  traceId: string,
  spanId?: string
): SafeLogLinkResult {
  const cleanTraceId = traceId.trim();
  if (!cleanTraceId) {
    return { url: null, error: "Trace ID is empty." };
  }

  const { baseUrl, error } = sanitizeBaseUrl(rawBaseUrl);
  if (!baseUrl) {
    return { url: null, error };
  }

  const encTrace = encodeURIComponent(cleanTraceId);
  const cleanSpanId = spanId?.trim() || "";
  const encSpan = cleanSpanId ? encodeURIComponent(cleanSpanId) : "";

  let candidate: string;
  switch (platform) {
    case "datadog": {
      const ddQuery = cleanSpanId
        ? `trace_id:${cleanTraceId} span_id:${cleanSpanId}`
        : `trace_id:${cleanTraceId}`;
      candidate = `${baseUrl}/logs?query=${encodeURIComponent(ddQuery)}`;
      break;
    }
    case "elastic": {
      const kuery = cleanSpanId
        ? `trace.id:"${cleanTraceId}" and span.id:"${cleanSpanId}"`
        : `trace.id:"${cleanTraceId}"`;
      candidate = `${baseUrl}/app/discover#/?_a=(query:(language:kuery,query:'${encodeURIComponent(kuery)}'))`;
      break;
    }
    case "grafana": {
      const exploreState = JSON.stringify({
        queries: [
          {
            refId: "A",
            query: cleanSpanId
              ? `${cleanTraceId} ${cleanSpanId}`
              : cleanTraceId,
          },
        ],
      });
      candidate = `${baseUrl}/explore?left=${encodeURIComponent(exploreState)}&traceId=${encTrace}${
        encSpan ? `&spanId=${encSpan}` : ""
      }`;
      break;
    }
    case "chronicle": {
      const udmQuery = cleanSpanId
        ? `metadata.product_log_id = "${cleanTraceId}" AND additional.fields["span_id"] = "${cleanSpanId}"`
        : `metadata.product_log_id = "${cleanTraceId}"`;
      candidate = `${baseUrl}/searchResults?query=${encodeURIComponent(udmQuery)}&trace_id=${encTrace}`;
      break;
    }
    case "newrelic": {
      const nrQuery = cleanSpanId
        ? `trace.id:"${cleanTraceId}" span.id:"${cleanSpanId}"`
        : `trace.id:"${cleanTraceId}"`;
      candidate = `${baseUrl}/logger?query=${encodeURIComponent(nrQuery)}`;
      break;
    }
    case "kusto": {
      const kql = cleanSpanId
        ? `Traces | where TraceId == "${cleanTraceId}" and SpanId == "${cleanSpanId}" | order by Timestamp asc`
        : `Traces | where TraceId == "${cleanTraceId}" | order by Timestamp asc`;
      candidate = `${baseUrl}/clusters/default/databases/telemetry?query=${encodeURIComponent(kql)}`;
      break;
    }
    case "splunk": {
      const spl = cleanSpanId
        ? `search trace_id="${cleanTraceId}" span_id="${cleanSpanId}"`
        : `search trace_id="${cleanTraceId}"`;
      candidate = `${baseUrl}/en-US/app/search/search?q=${encodeURIComponent(spl)}`;
      break;
    }
  }

  // Final defense-in-depth verification on the constructed URL
  try {
    const verified = new URL(candidate);
    if (verified.protocol !== "https:" && verified.protocol !== "http:") {
      return { url: null, error: "Constructed URL failed scheme validation." };
    }
    return { url: verified.toString(), error: null };
  } catch {
    return { url: null, error: "Failed to construct a valid external log URL." };
  }
}
