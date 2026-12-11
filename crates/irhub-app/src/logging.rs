//! Logging

use std::fmt::{self, Write as _};
use std::path::Path;

use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::{FmtContext, FormatEvent, FormatFields};
use tracing_subscriber::prelude::*;
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::{EnvFilter, fmt as tsfmt};

const LOG_QUEUE_LINES: usize = 4096;

pub fn init(dir: &Path) -> Option<WorkerGuard> {
    let _ = std::fs::create_dir_all(dir);
    let name = format!("log-{}.txt", chrono::Local::now().format("%Y-%m-%d %H_%M_%S"));
    let filter = || {
        EnvFilter::try_from_env("IRHUB_LOG")
            .unwrap_or_else(|_| EnvFilter::new("info,irhub=debug,irHub=debug"))
    };

    let file = std::fs::File::create(dir.join(name)).ok();
    let (file_layer, guard) = match file {
        Some(file) => {
            let (writer, guard) = tracing_appender::non_blocking::NonBlockingBuilder::default()
                .buffered_lines_limit(LOG_QUEUE_LINES)
                .finish(file);
            let layer = tsfmt::layer()
                .with_ansi(false)
                .with_writer(writer)
                .event_format(LegacyFormat)
                .with_filter(filter());
            (Some(layer), Some(guard))
        }
        None => (None, None),
    };
    let console = cfg!(debug_assertions).then(|| {
        tsfmt::layer()
            .with_ansi(false)
            .event_format(LegacyFormat)
            .with_filter(filter())
    });
    let _ = tracing_subscriber::registry()
        .with(file_layer)
        .with(console)
        .try_init();

    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        tracing::error!("Unhandled panic: {info}");
        default_hook(info);
    }));
    guard
}

struct LegacyFormat;

impl<S, N> FormatEvent<S, N> for LegacyFormat
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    N: for<'a> FormatFields<'a> + 'static,
{
    fn format_event(
        &self,
        _ctx: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &Event<'_>,
    ) -> fmt::Result {
        let meta = event.metadata();
        let mut fields = Fields::default();
        event.record(&mut fields);

        let now = chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f %:z");
        write!(writer, "{now} [{}] ", level_abbreviation(*meta.level()))?;

        let target = fields.log_target.as_deref().unwrap_or(meta.target());
        if !target.to_ascii_lowercase().starts_with("irhub") {
            let krate = target.split("::").next().unwrap_or(target);
            write!(writer, "{krate}: ")?;
        }
        writeln!(writer, "{}{}", fields.message, fields.rest)
    }
}

fn level_abbreviation(level: Level) -> &'static str {
    match level {
        Level::TRACE => "VRB",
        Level::DEBUG => "DBG",
        Level::INFO => "INF",
        Level::WARN => "WRN",
        Level::ERROR => "ERR",
    }
}

#[derive(Default)]
struct Fields {
    message: String,
    rest: String,
    log_target: Option<String>,
}

impl Fields {
    fn push(&mut self, field: &Field, value: impl fmt::Display) {
        match field.name() {
            "message" => {
                let _ = write!(self.message, "{value}");
            }
            "log.target" => self.log_target = Some(value.to_string()),
            name if name.starts_with("log.") => {}
            name => {
                let _ = write!(self.rest, " {name}={value}");
            }
        }
    }
}

impl Visit for Fields {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.push(field, value);
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.push(field, format_args!("{value:?}"));
    }
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::sync::{Arc, Mutex};

    use super::*;

    #[derive(Clone, Default)]
    struct Buffer(Arc<Mutex<Vec<u8>>>);

    impl io::Write for Buffer {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0
                .lock()
                .map_err(|_| io::Error::other("poisoned"))?
                .extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn lines_use_the_1x_layout() {
        let buffer = Buffer::default();
        let out = buffer.clone();
        let subscriber = tracing_subscriber::registry().with(
            tsfmt::layer()
                .with_ansi(false)
                .with_writer(move || out.clone())
                .event_format(LegacyFormat),
        );
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!("Starting {}..", "SimHub");
            tracing::debug!(pid = 42, "Killing process");
            tracing::warn!(target: "velopack::manager", "Auto-locating app manifest...");
        });
        let text = String::from_utf8(buffer.0.lock().unwrap().clone()).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(&lines[0][31..], "[INF] Starting SimHub..");
        assert_eq!(&lines[1][31..], "[DBG] Killing process pid=42");
        assert_eq!(&lines[2][31..], "[WRN] velopack: Auto-locating app manifest...");
    }
}
