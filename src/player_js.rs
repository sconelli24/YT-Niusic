//! Descifrado de las URLs de audio que YouTube entrega a clientes con sesión.
//!
//! Esas URLs llevan una firma y un parámetro `n` que solo el JavaScript de su reproductor sabe
//! transformar. En lugar de recortar funciones del código, que cambia seguido, se evalúa el reproductor
//! completo en QuickJS y se llama a la función que él mismo usa para armar la URL final. El intérprete no
//! tiene acceso a red, disco ni sesión, y corre con límites de memoria y tiempo.

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow};
use rquickjs::context::EvalOptions;
use rquickjs::{CatchResultExt, Context, Ctx, Runtime};
use stream_download::http::reqwest::{Url, header::USER_AGENT};

const BROWSER_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:140.0) Gecko/20100101 Firefox/140.0";
const FETCH_TIMEOUT: Duration = Duration::from_secs(30);
const RUN_TIMEOUT: Duration = Duration::from_secs(5);
const MEMORY_LIMIT: usize = 128 * 1024 * 1024;
const JS_STACK: usize = 4 * 1024 * 1024;
const THREAD_STACK: usize = 8 * 1024 * 1024;

/// Fin de la función autoejecutable que envuelve al reproductor.
const PLAYER_END: &str = "})(_yt_player)";

/// Lo mínimo del navegador que el reproductor consulta al cargar.
const BROWSER_STUB: &str = r#"
var window=globalThis,self=globalThis,document={},navigator={userAgent:""};
var location={hash:"",host:"www.youtube.com",hostname:"www.youtube.com",
  href:"https://www.youtube.com/watch?v=x",origin:"https://www.youtube.com",
  protocol:"https:",pathname:"/watch",search:"?v=x"};
var XMLHttpRequest=function(){};
"#;

/// Arma la URL y la pasa a texto. El método que la serializa tiene un nombre minificado que cambia entre
/// versiones, así que se reconoce por lo que devuelve.
const SERIALIZE_URL: &str = r#"(function(url,param,signature){
  var built=__buildUrl(url,param,signature);
  var names=Object.getOwnPropertyNames(Object.getPrototypeOf(built));
  for(var i=0;i<names.length;i++){
    if(["constructor","get","set","clone"].includes(names[i]))continue;
    try{var text=built[names[i]]();if(typeof text==="string"&&text.startsWith("https://"))return text}catch(e){}
  }
  throw new Error("no se pudo serializar la URL");
})"#;

/// Versión concreta del reproductor web de YouTube, lista para descifrar URLs.
pub struct PlayerJs {
    code: String,
    signature_timestamp: u64,
}

impl PlayerJs {
    /// Descarga el reproductor que YouTube publica en este momento.
    pub async fn fetch() -> Result<Self> {
        let loader = get_text("https://www.youtube.com/iframe_api").await?;
        let id = between(&loader, r"player\/", r"\/")
            .filter(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric()))
            .ok_or_else(|| anyhow!("no se encontró la versión del reproductor de YouTube"))?;
        let js = get_text(&format!(
            "https://www.youtube.com/s/player/{id}/player_ias.vflset/en_US/base.js"
        ))
        .await?;
        Self::parse(&js).with_context(|| format!("reproductor {id} no reconocido"))
    }

    fn parse(js: &str) -> Result<Self> {
        let signature_timestamp = js
            .split_once("signatureTimestamp:")
            .map(|(_, rest)| rest.split(|c: char| !c.is_ascii_digit()).next())
            .and_then(|digits| digits?.parse().ok())
            .ok_or_else(|| anyhow!("falta signatureTimestamp"))?;
        let builder =
            find_url_builder(js).ok_or_else(|| anyhow!("falta la función que arma las URLs"))?;
        let end = js
            .rfind(PLAYER_END)
            .ok_or_else(|| anyhow!("final inesperado"))?;
        let (body, tail) = js.split_at(end);
        Ok(Self {
            code: format!("{body};globalThis.__buildUrl={builder};{tail}"),
            signature_timestamp,
        })
    }

    /// Valor que hay que enviar al pedir los formatos, para que la firma corresponda a este reproductor.
    pub fn signature_timestamp(&self) -> u64 {
        self.signature_timestamp
    }

    /// Convierte un `signatureCipher` en la URL final de descarga.
    pub async fn decipher(self: Arc<Self>, signature_cipher: &str) -> Result<String> {
        let cipher = Cipher::parse(signature_cipher)?;
        let (tx, rx) = tokio::sync::oneshot::channel();
        // Hilo propio: el parser necesita más pila de la que dan los de tokio
        std::thread::Builder::new()
            .name("yt-niusic-js".into())
            .stack_size(THREAD_STACK)
            .spawn(move || {
                let _ = tx.send(self.build_url(&cipher, RUN_TIMEOUT));
            })?;
        rx.await.context("el descifrado terminó inesperadamente")?
    }

    fn build_url(&self, cipher: &Cipher, time_limit: Duration) -> Result<String> {
        let runtime = Runtime::new()?;
        runtime.set_memory_limit(MEMORY_LIMIT);
        runtime.set_max_stack_size(JS_STACK);
        let started = Instant::now();
        runtime.set_interrupt_handler(Some(Box::new(move || started.elapsed() > time_limit)));

        let url = Context::full(&runtime)?.with(|ctx| -> Result<String> {
            run(&ctx, BROWSER_STUB)?;
            run(&ctx, &self.code)?;
            let args = [&cipher.url, &cipher.param, &cipher.signature]
                .map(|arg| serde_json::Value::from(arg.as_str()).to_string())
                .join(",");
            ctx.eval(format!("{SERIALIZE_URL}({args})"))
                .catch(&ctx)
                .map_err(|e| anyhow!("{e}"))
        })?;
        check_media_url(&url)?;
        Ok(url)
    }
}

struct Cipher {
    url: String,
    param: String,
    /// Tal como llega, aún codificada: el reproductor la decodifica por su cuenta.
    signature: String,
}

impl Cipher {
    fn parse(raw: &str) -> Result<Self> {
        let field = |name: &str| {
            raw.split('&')
                .find_map(|pair| pair.strip_prefix(name)?.strip_prefix('='))
        };
        let decoded = Url::parse(&format!("https://localhost/?{raw}"))?;
        let url = decoded
            .query_pairs()
            .find_map(|(key, value)| (key == "url").then(|| value.into_owned()))
            .ok_or_else(|| anyhow!("signatureCipher sin URL"))?;
        Ok(Self {
            url,
            param: field("sp").unwrap_or("signature").to_string(),
            signature: field("s")
                .ok_or_else(|| anyhow!("signatureCipher sin firma"))?
                .to_string(),
        })
    }
}

fn run(ctx: &Ctx<'_>, code: &str) -> Result<()> {
    let mut options = EvalOptions::default();
    // El reproductor espera que `this` sea el objeto global
    options.strict = false;
    ctx.eval_with_options(code, options)
        .catch(ctx)
        .map_err(|e| anyhow!("{e}"))
}

/// Busca el nombre de la función que recibe (url, parámetro, firma) y devuelve la URL final.
fn find_url_builder(js: &str) -> Option<&str> {
    const SIGNATURE: &str = "=function(a,b,c){";
    const MAX_DISTANCE: usize = 300;

    js.match_indices(r#"a.set("alr","yes");c&&"#)
        .find_map(|(marker, _)| {
            let before = &js[..marker];
            let start = before.rfind(SIGNATURE)?;
            let body = &before[start..];
            if body.len() > MAX_DISTANCE || !body.contains("a=new g.") {
                return None;
            }
            let is_name = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '$' | '.');
            let name = &js[js[..start].trim_end_matches(is_name).len()..start];
            (!name.is_empty()).then_some(name)
        })
}

/// La URL sale de código ajeno: solo se acepta si apunta a los servidores de audio de YouTube.
fn check_media_url(url: &str) -> Result<()> {
    let parsed = Url::parse(url).context("el reproductor devolvió una URL inválida")?;
    let trusted = parsed.scheme() == "https"
        && parsed
            .host_str()
            .is_some_and(|host| host.ends_with(".googlevideo.com"));
    if trusted {
        Ok(())
    } else {
        Err(anyhow!("el reproductor devolvió una URL de otro servidor"))
    }
}

async fn get_text(url: &str) -> Result<String> {
    let response = crate::http::client()
        .get(url)
        .timeout(FETCH_TIMEOUT)
        .header(USER_AGENT, BROWSER_UA)
        .send()
        .await?
        .error_for_status()?;
    Ok(response.text().await?)
}

fn between<'a>(text: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let (_, rest) = text.split_once(start)?;
    rest.split_once(end).map(|(found, _)| found)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reproductor en miniatura con la misma estructura que el real.
    fn fake_player(builder_body: &str) -> String {
        format!(
            r#"var _yt_player={{}};(function(g){{var window=this;'use strict';var AP;
var cfg={{signatureTimestamp:20802}};
g.ur=function(a){{this.url=a;this.params={{}}}};
AP=function(a,b,c){{b=b===void 0?"":b;a=new g.ur(a,!0);a.set("alr","yes");c&&({builder_body});return a}};
g.ur.prototype.set=function(a,b){{this.params[a]=b}};
g.ur.prototype.get=function(a){{return this.params[a]}};
g.ur.prototype.wf=function(){{var u=this.url;for(var k in this.params)u+="&"+k+"="+this.params[k];return u}};
g.ur.prototype.clone=function(){{return this}};
}})(_yt_player);"#
        )
    }

    const REVERSE: &str = r#"a.set(b,decodeURIComponent(c).split("").reverse().join(""))"#;

    fn cipher(host: &str) -> Cipher {
        Cipher::parse(&format!(
            "s=abc%3D&sp=sig&url=https%3A%2F%2F{host}%2Fvideoplayback%3Fitag%3D141"
        ))
        .unwrap()
    }

    #[test]
    fn builds_the_final_url_with_the_players_own_function() {
        let player = PlayerJs::parse(&fake_player(REVERSE)).unwrap();
        assert_eq!(player.signature_timestamp(), 20802);
        assert_eq!(
            player
                .build_url(&cipher("rr1.googlevideo.com"), RUN_TIMEOUT)
                .unwrap(),
            "https://rr1.googlevideo.com/videoplayback?itag=141&alr=yes&sig==cba"
        );
    }

    #[test]
    fn rejects_urls_outside_youtube_servers() {
        let player = PlayerJs::parse(&fake_player(REVERSE)).unwrap();
        for host in ["evil.example", "googlevideo.com.evil.example"] {
            assert!(player.build_url(&cipher(host), RUN_TIMEOUT).is_err());
        }
    }

    #[test]
    fn stops_scripts_that_never_finish() {
        let player = PlayerJs::parse(&fake_player("function(){for(;;);}()")).unwrap();
        let result = player.build_url(&cipher("rr1.googlevideo.com"), Duration::from_millis(100));
        assert!(result.is_err());
    }

    #[test]
    fn unknown_players_are_reported_instead_of_guessed() {
        assert!(PlayerJs::parse("signatureTimestamp:1;})(_yt_player)").is_err());
        assert!(PlayerJs::parse("").is_err());
    }
}
