<p align="center">
  <img src="assets/icon.png" alt="YT-Niusic icon" width="96" />
</p>

# YT-Niusic

Reproductor de consola (TUI) ultraliviano y retro (**Amber Monochrome Console**) para **YouTube Music**, escrito 100% en **Rust** (`ratatui` + `rustypipe` + `rodio`/`symphonia` + `stream-download` + `souvlaki`), sin Chromium/Electron ni dependencias externas obligatorias.

## Funcionalidades

- **Estética Amber Monochrome Console**: interfaz de terminal en negro obsidiana (`#110D08`) y ámbar cálido (`#FFB02E`), ultraliviana (~10–20 MB de RAM).
- **Buscador de canciones, álbumes y artistas**: resultados directos de YouTube Music con vista completa de pistas de cada álbum. Cada artista muestra sus canciones más escuchadas, el acceso a todas ellas y su discografía completa.
- **Biblioteca completa**: historial, Me gusta, álbumes y playlists guardadas. Las playlists y tus Me gusta se reproducen en orden y, al terminar, siguen con la radio.
- **Reproducción continua**: si una canción no está disponible, salta a la siguiente; tras 3 fallos seguidos se detiene y muestra el motivo.
- **Radio / Autoplay infinito de Google**: al reproducir cualquier canción o álbum, carga automáticamente la cola *"A continuación"* generada por Google y la recarga de forma indefinida cuando quedan 3 pistas o menos.
- **Teclas multimedia de Windows (SMTC)**: Play/Pausa/Siguiente/Anterior desde tu teclado físico o auriculares Bluetooth incluso con la terminal minimizada, mostrando título y artista en el overlay multimedia de Windows.
- **Me gusta / No me gusta sincronizados**: visualiza si la canción actual tiene Like o Dislike y califícala en tiempo real con `f`/`L` o `D` directamente contra tu cuenta de YouTube Music. Tus canciones con Me gusta aparecen marcadas con `♥` en todas las listas.
- **Inicio de sesión directo con Google + cifrado Windows DPAPI**: al abrir la app sin sesión, puedes iniciar sesión directamente en la página oficial de Google (ventana aislada de Edge/Chrome con soporte completo de 2FA/Passkeys). La sesión se captura automáticamente, se cifra con Windows DPAPI y persiste en el dispositivo para no volver a pedir credenciales al reabrir.
- **Actualizador automático integrado**: al iniciar, comprueba en segundo plano si existe una nueva versión en GitHub Releases y permite actualizar `yt-niusic.exe` presionando `u` directamente desde la app. Antes de instalar verifica que el SHA-256 coincida con el publicado por GitHub.
- **Audio eficiente y de alta calidad**: selecciona el stream AAC/M4A de mayor bitrate disponible (256 kbps si inicias sesión con una cuenta Premium; si no, unos 128 kbps) usando streaming por bloques `Range` de 512 KB, *prefetch* de la siguiente canción y normalización de sonoridad automática.

## Privacidad y seguridad de tu cuenta

- **Inicio de sesión oficial sin exponer contraseñas**: tus credenciales de Google se introducen únicamente en `accounts.google.com` dentro de un perfil temporal aislado que se cierra y borra de forma segura en cuanto se valida la sesión.
- **Cifrado nativo con Windows DPAPI**: la sesión se almacena cifrada en `%LOCALAPPDATA%\yt-niusic\YT-Niusic\data\session.dpapi` (vinculada exclusivamente a tu usuario de Windows en esta PC y fuera del repositorio), manteniendo la sesión activa al reabrir la app.
- **Solo Windows**: DPAPI no existe en otros sistemas. Si compilas la app fuera de Windows, la sesión se mantiene únicamente en memoria y se pierde al cerrar; nunca se guarda sin cifrar.
- **Log local sin secretos**: los errores se registran en `%LOCALAPPDATA%\yt-niusic\YT-Niusic\data\logs\yt-niusic.log` (máx. ~1 MB más una copia anterior), sin cookies, tokens ni URLs de audio firmadas.
- **Filtrado de mínimo privilegio**: tanto en el login por navegador como al importar `cookies.txt` o pegar la cabecera `Cookie`, se descartan cookies innecesarias (tracking/anuncios/otros dominios) conservando solo las requeridas por `music.youtube.com`.
- **Limpieza de memoria y disco**: los buffers en RAM se limpian con `zeroize`, el perfil temporal del login y cualquier `cookies.txt` importado se sobrescriben y eliminan automáticamente, y `.no_reporter()` evita volcados en disco.

## Cómo ejecutar

```powershell
# Compilar versión optimizada
cargo build --release

# Ejecutar en Windows Terminal / PowerShell
.\target\release\yt-niusic.exe
```

## Atajos de teclado

- `/` o `s`: buscar canciones, álbumes o artistas (`Enter` ejecuta, `Esc` sale)
- `1`–`5` (o `F1`–`F5`): cambiar entre `SONGS`, `ALBUMS`, `LIBRARY`, `AUTH` y `ARTISTS`
- `?`: ver todos los atajos (la línea inferior muestra los útiles en cada pantalla)
- `v`: portada y letra de la canción que suena (`↑/↓` recorre la letra, `c` alterna la portada entre ámbar y color, `Esc` vuelve)
- `Tab`: alternar foco entre el catálogo y la cola `UP NEXT`
- `↑/↓` o `j/k` + `Enter`: navegar y reproducir (`Esc`/`Backspace` vuelve desde un álbum o un artista)
- `Espacio`: Play / Pausa · `n`/`p`: Siguiente / Anterior · `←`/`→`: Seek ±10s · `+`/`-`: Volumen
- `f` / `L`: alternar Me gusta (Like) · `D`: alternar No me gusta (Dislike)
- `a`: toggle Autoplay (Google Radio) · `e`: agregar a la cola · `q`: salir
- En la pantalla inicial (sin sesión): `Enter`/`g` (iniciar sesión con Google), `o` (OAuth TV), `i`/`c` (cookies), `s`/`Esc` (continuar como invitado)
- En `LIBRARY`: `h` (Historial), `l` (Me gusta), `b` (Álbumes guardados), `m` (Mis playlists)
- En `AUTH`: `g` (iniciar sesión con Google en navegador), `o` (OAuth TV), `i` (importar `cookies.txt`), `c` (pegar Cookie enmascarado), `t` (auto-borrar `.txt`), `x` (cerrar sesión completa)

## Pruebas

```powershell
# Pruebas unitarias (reproducción, cola, radio, actualizador, DPAPI y filtrado de cookies)
cargo test --lib

# Prueba de integración real contra YouTube Music (búsqueda, álbumes, radio + decodificación de audio)
cargo test --test ytm_integration -- --ignored --nocapture

# App completa reproduciendo sin volumen (requiere red y dispositivo de audio)
cargo test --lib live_app -- --ignored --nocapture
```

## Publicar una versión

Actualiza `version` en `Cargo.toml`, haz commit y sube el tag `vX.Y.Z`. GitHub Actions prueba, compila y publica `yt-niusic.exe` con su certificado de procedencia, que puedes comprobar con `gh attestation verify yt-niusic.exe --repo sconelli24/YT-Niusic`.

## Licencia

Distribuido bajo licencia [MIT](LICENSE).
