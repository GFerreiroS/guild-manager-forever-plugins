//! Plugin oficial `raidmgr/resend`: envía los correos que pide el core (`send-email`) con la
//! API de Resend (<https://resend.com/docs/api-reference/emails/send-email>).
//!
//! El core lo llama en segundo plano con `{"to","subject","text","html"}` cuando tiene la
//! concesión `write:email` en modo directo. Necesita los secretos `api_key` y `from`.

use raidmgr_plugin_sdk::prelude::*;
use raidmgr_plugin_sdk::{outbound_http, secrets};
use serde::{Deserialize, Serialize};

const API_URL: &str = "https://api.resend.com/emails";
/// Último envío (para el panel del GM). Nunca guarda destinatarios ni contenido.
const KV_LAST: &str = "last";
/// Tope de lo que se copia de una respuesta de error de Resend al log y al panel.
const ERROR_MAX: usize = 300;

/// Lo que manda el core.
#[derive(Debug, Deserialize)]
pub struct Email {
    pub to: String,
    pub subject: String,
    pub text: String,
    pub html: String,
}

#[derive(Debug, Serialize)]
struct SendBody<'a> {
    from: &'a str,
    to: [&'a str; 1],
    subject: &'a str,
    text: &'a str,
    html: &'a str,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Last {
    at_ms: i64,
    error: Option<String>,
}

struct Credentials {
    api_key: String,
    from: String,
}

fn secret(name: &str) -> Result<Option<String>, PluginError> {
    Ok(secrets::get(name)?
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty()))
}

fn credentials() -> Result<Option<Credentials>, PluginError> {
    Ok(match (secret("api_key")?, secret("from")?) {
        (Some(api_key), Some(from)) => Some(Credentials { api_key, from }),
        _ => None,
    })
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// Cuerpo JSON de la petición a Resend.
pub fn request_body(from: &str, email: &Email) -> Result<String, PluginError> {
    json::to_string(&SendBody {
        from,
        to: [email.to.as_str()],
        subject: &email.subject,
        text: &email.text,
        html: &email.html,
    })
}

/// Texto corto de un error de Resend (`{"name","message"}`), o el cuerpo recortado.
pub fn error_message(status: u16, body: &str) -> String {
    #[derive(Deserialize)]
    struct ApiError {
        message: Option<String>,
    }
    let msg = json::parse::<ApiError>(body)
        .ok()
        .and_then(|e| e.message)
        .unwrap_or_else(|| body.to_owned());
    let msg: String = msg.chars().take(ERROR_MAX).collect();
    format!("HTTP {status}: {msg}")
}

fn record(error: Option<String>) {
    let last = Last {
        at_ms: now_ms(),
        error,
    };
    if let Ok(s) = json::to_string(&last) {
        // Si no se puede guardar, solo se pierde el dato del panel.
        let _ = kv::set(KV_LAST, s.as_bytes());
    }
}

fn send_email(args_json: &str) -> Result<String, PluginError> {
    let email: Email = json::parse(args_json)?;
    if !email.to.contains('@') {
        return Err(PluginError::Invalid("to".into()));
    }
    let Some(c) = credentials()? else {
        log(logging::Level::Warn, "faltan los secretos api_key y from");
        record(Some("missing-secrets".into()));
        return Err(PluginError::Invalid(
            "faltan los secretos api_key y from".into(),
        ));
    };
    let body = request_body(&c.from, &email)?;
    let header = |name: &str, value: String| HttpHeader {
        name: name.into(),
        value,
    };
    let r = outbound_http::send(&HttpRequest {
        method: "POST".into(),
        url: API_URL.into(),
        headers: vec![
            header("authorization", format!("Bearer {}", c.api_key)),
            header("content-type", "application/json".into()),
        ],
        body: body.into_bytes(),
    });
    let r = match r {
        Ok(r) => r,
        Err(e) => {
            record(Some(format!("{e:?}")));
            return Err(e);
        }
    };
    if (200..300).contains(&r.status) {
        record(None);
        Ok("{}".into())
    } else {
        let msg = error_message(r.status, &String::from_utf8_lossy(&r.body));
        log(logging::Level::Warn, &format!("Resend: {msg}"));
        record(Some(msg.clone()));
        Err(PluginError::Internal(msg))
    }
}

/// Fecha UTC legible de un instante en ms.
pub fn fmt_utc(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let (days, tod) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02} UTC",
        tod / 3600,
        (tod % 3600) / 60
    )
}

fn badge(level: BadgeLevel, label: String) -> Component {
    Component::Badge(raidmgr_plugin_sdk::ui::Badge { label, level })
}

fn panel(locale: &str) -> Result<Panel, PluginError> {
    let es = locale == "es";
    let t = |a: &str, b: &str| if es { a.to_owned() } else { b.to_owned() };
    let mut components = Vec::new();
    if credentials()?.is_none() {
        components.push(badge(
            BadgeLevel::Warn,
            t(
                "Faltan los secretos api_key y from",
                "Missing api_key and from secrets",
            ),
        ));
        components.push(Component::Text(t(
            "Crea una clave en resend.com/api-keys, verifica tu dominio y pon aquí api_key y from (p. ej. \"Raid Manager <raid@tudominio.com>\"). Después concede write:email en modo directo.",
            "Create a key at resend.com/api-keys, verify your domain and enter api_key and from here (e.g. \"Raid Manager <raid@yourdomain.com>\"). Then grant write:email in direct mode.",
        )));
    } else {
        components.push(badge(BadgeLevel::Ok, t("Configurado", "Configured")));
    }
    let last =
        kv::get(KV_LAST)?.and_then(|b| json::parse::<Last>(&String::from_utf8_lossy(&b)).ok());
    match last {
        None => components.push(Component::Text(t(
            "Aún no se ha enviado ningún correo.",
            "No email has been sent yet.",
        ))),
        Some(l) => {
            let value = match &l.error {
                None => format!("{} · {}", fmt_utc(l.at_ms), t("enviado", "sent")),
                Some(e) if e == "missing-secrets" => {
                    format!(
                        "{} · {}",
                        fmt_utc(l.at_ms),
                        t("faltan los secretos", "missing secrets")
                    )
                }
                Some(e) => format!("{} · {e}", fmt_utc(l.at_ms)),
            };
            components.push(Component::Pairs(vec![KeyValue {
                key: t("Último envío", "Last email"),
                value,
            }]));
        }
    }
    Ok(Panel {
        title: "Resend".into(),
        components,
    })
}

struct Resend;

impl Guest for Resend {
    fn init(_config_json: String) -> Result<(), PluginError> {
        Ok(())
    }

    fn on_event(_event: CoreEvent) -> Result<(), PluginError> {
        Ok(())
    }

    fn on_schedule(job: String) -> Result<(), PluginError> {
        Err(PluginError::Invalid(format!("tarea desconocida: {job}")))
    }

    fn on_http(_request: HttpRequest) -> HttpResponse {
        raidmgr_plugin_sdk::http_response(404, "text/plain", "no encontrado")
    }

    fn render_panel(context: RenderContext) -> Result<Option<Panel>, PluginError> {
        match context.slot {
            Slot::PluginAdmin => panel(&context.locale).map(Some),
            _ => Ok(None),
        }
    }

    fn on_action(
        action_id: String,
        _payload_json: Option<String>,
        _viewer_user_id: Option<i64>,
    ) -> Result<(), PluginError> {
        Err(PluginError::Invalid(action_id))
    }

    fn call(function: String, args_json: String) -> Result<String, PluginError> {
        match function.as_str() {
            "send-email" => send_email(&args_json),
            _ => Err(PluginError::NotFound),
        }
    }
}

raidmgr_plugin_sdk::export_plugin!(Resend with_types_in raidmgr_plugin_sdk::bindings);

#[cfg(test)]
mod tests {
    use super::{Email, error_message, fmt_utc, request_body};

    #[test]
    fn builds_the_resend_request() {
        let e = Email {
            to: "ana@example.com".into(),
            subject: "Hola".into(),
            text: "t".into(),
            html: "<p>t</p>".into(),
        };
        let body = request_body("Raid <raid@example.com>", &e).unwrap_or_default();
        assert_eq!(
            body,
            r#"{"from":"Raid <raid@example.com>","to":["ana@example.com"],"subject":"Hola","text":"t","html":"<p>t</p>"}"#
        );
    }

    #[test]
    fn short_error_messages() {
        assert_eq!(
            error_message(
                422,
                r#"{"name":"validation_error","message":"Invalid `from` field."}"#
            ),
            "HTTP 422: Invalid `from` field."
        );
        assert_eq!(error_message(500, "boom"), "HTTP 500: boom");
        assert_eq!(
            error_message(500, &"x".repeat(1000)).len(),
            "HTTP 500: ".len() + 300
        );
    }

    #[test]
    fn utc_dates() {
        assert_eq!(fmt_utc(0), "1970-01-01 00:00 UTC");
        assert_eq!(fmt_utc(1_765_000_000_000), "2025-12-06 05:46 UTC");
    }
}
