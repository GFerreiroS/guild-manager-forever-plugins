# Plugins del Raid Manager de WoW Forever

Plugins oficiales del [Raid Manager](https://github.com/GFerreiroS/guild-manager-forever) y su
**marketplace**: el core lee este repositorio (Administración → Plugins → Marketplace) y desde
ahí se instalan y se actualizan sin reiniciar.

| Plugin | Qué hace |
|---|---|
| `raidmgr/blizzard-forever` | Entrar con Battle.net, sincronizar el roster de la guild y las imágenes de los personajes (API de WoW Forever). |
| `raidmgr/resend` | Envía los correos del Raid Manager (recuperar la contraseña) con [Resend](https://resend.com). |

## Formato del marketplace

```text
marketplace.toml                 [marketplace] name, description
dist/<editor>__<nombre>/         lo que instala el core: plugin.toml, el .wasm y locales/
plugins/<nombre>/                código fuente (Rust → wasm32-wasip2) y tests de contrato
```

Cualquier repositorio git con este formato sirve como marketplace: el GM lo añade pegando su URL.

## Desarrollo

Los plugins usan el SDK (`raidmgr-plugin-sdk`) y el host de pruebas (`raidmgr-plugin-testkit`)
del core como dependencias git (rama `main`).

```bash
rustup target add wasm32-wasip2
cargo test                                  # unitarios y de contrato (host real, sin red)
cargo clippy --all-targets -- -D warnings
scripts/build-dist.sh                       # compila y rellena dist/
```

Los tests usan las consultas preparadas de sqlx del core: exporta `SQLX_OFFLINE=true` si tienes
`DATABASE_URL` en el entorno.

Para compilar contra una copia local del core (p. ej. con cambios aún sin publicar), crea
`.cargo/config.toml` (ignorado por git):

```toml
[patch."https://github.com/GFerreiroS/guild-manager-forever.git"]
raidmgr-plugin-sdk = { path = "../raidmgr/crates/raidmgr-plugin-sdk" }
raidmgr-plugin-testkit = { path = "../raidmgr/crates/raidmgr-plugin-testkit" }
raidmgr-plugin-host = { path = "../raidmgr/crates/raidmgr-plugin-host" }

[env]
SQLX_OFFLINE = { value = "true", force = true }
```

## Publicar una versión

1. Sube `version` en `plugins/<nombre>/plugin.toml`.
2. `scripts/build-dist.sh` y commit de `dist/`.
3. En la web: Marketplace → «Actualizar catálogo» → «Actualizar». Si la versión nueva pide
   permisos nuevos, empiezan denegados hasta que el GM los apruebe.

El contrato (`wit/raidmgr-plugin.wit`) está en borrador (0.1): un cambio que rompa obliga a
recompilar los plugins.

## Licencia

MIT
