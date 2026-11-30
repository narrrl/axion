//! OpenTelemetry trace export over OTLP/HTTP.
//!
//! The exporter runs on its own thread with a blocking HTTP client and
//! sends spans in batches, so a slow or absent collector never holds up a
//! request. Spans it cannot deliver are dropped.

use std::time::Duration;

use anyhow::{Context, bail};
use opentelemetry::trace::TracerProvider as _;
use opentelemetry_otlp::{SpanExporter, WithExportConfig};
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::propagation::TraceContextPropagator;
use opentelemetry_sdk::trace::{Sampler, SdkTracer, SdkTracerProvider};
use tracing_subscriber::registry::LookupSpan;

use crate::config::TelemetryConfig;

/// The installed exporter. Flush it with [`Telemetry::shutdown`] before the
/// process exits, or the last batch is lost.
#[derive(Debug)]
pub struct Telemetry {
    provider: SdkTracerProvider,
}

impl Telemetry {
    /// Build the exporter if `config` names an endpoint. Nothing is sent
    /// until the layer is installed.
    pub fn new(config: &TelemetryConfig) -> anyhow::Result<Option<Self>> {
        let Some(endpoint) = &config.otlp_endpoint else {
            return Ok(None);
        };
        if !(0.0..=1.0).contains(&config.sample_ratio) {
            bail!("telemetry.sample_ratio must lie between 0 and 1");
        }
        let exporter = SpanExporter::builder()
            .with_http()
            .with_endpoint(traces_url(endpoint))
            .with_timeout(Duration::from_secs(10))
            .build()
            .context("telemetry.otlp_endpoint")?;
        let provider = SdkTracerProvider::builder()
            .with_batch_exporter(exporter)
            .with_sampler(Sampler::ParentBased(Box::new(Sampler::TraceIdRatioBased(
                config.sample_ratio,
            ))))
            .with_resource(
                Resource::builder_empty()
                    .with_service_name(config.service_name.clone())
                    .with_attribute(opentelemetry::KeyValue::new(
                        "service.version",
                        env!("CARGO_PKG_VERSION"),
                    ))
                    .build(),
            )
            .build();
        Ok(Some(Self { provider }))
    }

    /// The `tracing` layer that turns spans into OpenTelemetry spans, and
    /// switches on `traceparent` propagation and the request span's
    /// attributes.
    pub fn layer<S>(&self) -> tracing_opentelemetry::OpenTelemetryLayer<S, SdkTracer>
    where
        S: tracing::Subscriber + for<'span> LookupSpan<'span>,
    {
        opentelemetry::global::set_text_map_propagator(TraceContextPropagator::new());
        psh_api::export_traces(true);
        // Thread, source location and busy/idle time say little about a
        // request and would ride along on every span.
        tracing_opentelemetry::layer()
            .with_tracer(self.provider.tracer("psh"))
            .with_threads(false)
            .with_location(false)
            .with_tracked_inactivity(false)
    }

    /// Send what is still buffered and stop the exporter.
    pub fn shutdown(self) {
        psh_api::export_traces(false);
        if let Err(error) = self.provider.shutdown() {
            tracing::warn!(%error, "trace export did not shut down cleanly");
        }
    }
}

/// `<base>/v1/traces`, unless the URL already names the traces path.
fn traces_url(endpoint: &str) -> String {
    let base = endpoint.trim_end_matches('/');
    if base.ends_with("/v1/traces") {
        base.to_owned()
    } else {
        format!("{base}/v1/traces")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_traces_path_is_added_once() {
        assert_eq!(
            traces_url("http://collector:4318"),
            "http://collector:4318/v1/traces"
        );
        assert_eq!(
            traces_url("http://collector:4318/"),
            "http://collector:4318/v1/traces"
        );
        assert_eq!(
            traces_url("https://otlp.example/v1/traces"),
            "https://otlp.example/v1/traces"
        );
    }

    #[test]
    fn nothing_is_built_without_an_endpoint_and_bad_ratios_fail() {
        assert!(
            Telemetry::new(&TelemetryConfig::default())
                .unwrap()
                .is_none()
        );
        let config = TelemetryConfig {
            otlp_endpoint: Some("http://127.0.0.1:4318".into()),
            sample_ratio: 1.5,
            ..TelemetryConfig::default()
        };
        assert!(Telemetry::new(&config).is_err());
    }
}
