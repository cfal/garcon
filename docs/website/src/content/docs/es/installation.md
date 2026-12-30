---
title: "Instalación"
description: "Instala Garcon en Linux x86-64 o macOS en Apple Silicon, desde el código fuente o con Docker, prepara los montajes de proyectos y las credenciales de agentes, y mantén alineadas las compilaciones del controlador y de los workers."
---

Instala primero un controlador. Añade ejecutores solo cuando necesites los repositorios, las credenciales o la capacidad de cómputo de otro equipo. Los controladores y los workers deberían ejecutar el mismo commit de Garcon.

Después de la primera ejecución, [inicia Garcon al iniciar sesión](/es/services/) con systemd, un LaunchAgent de macOS o el Programador de tareas de Windows.

## Linux y macOS {#linux-and-macos}

<span id="linux-x86-64"></span>

Usa el instalador en Linux x86-64 o macOS en Apple Silicon. En Mac con Intel, [compila desde el código fuente](#source-installation). En Linux arm64, usa [Docker](#docker) o [compila desde el código fuente](#source-installation).

El controlador, el ejecutor y la CLI son programas nativos en Rust. Solo necesitas Rust y Bun para compilar Garcon desde el código fuente.

Instala por separado Git y las CLI de agentes que vayas a usar. El push de Workbench necesita Git 2.29 o posterior. Para los pull requests, instala y autentica GitHub CLI (`gh`). Inicia sesión con la cuenta que ejecuta Garcon. Sustituye `~/repos` por un directorio existente que contenga tus proyectos.

```sh
curl -q -fsSL https://raw.githubusercontent.com/cfal/garcon/main/install.sh | sh
export PATH="$HOME/.local/bin:$PATH"
garcon-controller --project-base-dir ~/repos
```

El instalador selecciona el último paquete estable y enlaza `garcon-controller`, `garcon-executor` y `garcon-cli` en `~/.local/bin`. Añade ese directorio al perfil de tu shell para las sesiones futuras.

El instalador usa `curl` y `tar`. En Linux detecta musl con `ldd`, usa glibc por defecto y verifica las descargas con `sha256sum`. En Apple Silicon selecciona `darwin-arm64` y verifica las descargas con el `shasum` del sistema. Prefiere el instalador en macOS porque Gatekeeper puede bloquear descargas desde el navegador de binarios sin notarización de Apple.

Para instalar manualmente, descarga el [paquete de la versión](https://github.com/cfal/garcon/releases), mantén juntos sus contenidos e inicia `bin/garcon-controller` desde el directorio extraído.

El controlador sirve el espacio de trabajo en `http://127.0.0.1:8080` y guarda la configuración en `~/.garcon` por defecto. Inicia el ejecutor contiguo para el trabajo en Local. Continúa con la [configuración de la cuenta](/es/getting-started/#install-and-start).

## Instalación desde el código fuente {#source-installation}

Instala Git, Bun, una cadena de herramientas de C, tar y [rustup](https://rustup.rs/). El checkout fija la cadena de herramientas de Rust. Compila la aplicación web y los binarios nativos desde la misma revisión.

```sh
git clone https://github.com/cfal/garcon.git
cd garcon
bun run setup
bun run build
cargo build --locked --release -p garcon-controller -p garcon-executor -p garcon-cli
export PATH="$PWD/target/release:$PATH"
garcon-controller --project-base-dir ~/repos
```

Instala las CLI de agentes y las cadenas de herramientas de los proyectos en cada equipo donde se ejecutarán. Pon sus ejecutables en el `PATH` de la cuenta de servicio. Mantén `garcon-web.tar` en la raíz del checkout y el ejecutor junto al controlador.

## Docker {#docker}

Garcon publica `ghcr.io/cfal/garcon:main` para Linux amd64 y arm64. La imagen incluye las CLI de agentes compatibles, `garcon-cli`, Git, SSH y GitHub CLI. Desde un checkout de Garcon, crea `.env` junto a `docker-compose.yml`:

```dotenv
GARCON_IMAGE=ghcr.io/cfal/garcon:main
GARCON_PROJECT_DIR=/home/you/repos
```

```sh
docker compose pull garcon
docker compose up --no-build -d
```

La imagen publicada usa UID/GID 1000. El directorio del proyecto debe existir ya y ser accesible para esa cuenta. Aparece dentro del contenedor como `/projects`; usa esa ruta del contenedor en Nuevo chat, no la ruta del host.

La vinculación predeterminada en el host es loopback. Define `GARCON_HOST_ADDRESS=0.0.0.0` solo cuando se pretenda acceder desde otro dispositivo, y protege la conexión con autenticación y HTTPS.

## Cadenas de herramientas y persistencia {#toolchains-and-persistence}

Los agentes de los contenedores no pueden usar entornos de ejecución instalados solo en el host. Añade las herramientas de lenguaje a una imagen derivada. Para un UID/GID distinto que no sea root, compila en local con `GARCON_UID` y `GARCON_GID`, dejando `GARCON_IMAGE` sin definir.

Compose usa volúmenes con nombre para los datos del controlador, la configuración e historial nativos de los agentes, la configuración de Git, las skills y el estado de SSH. `docker compose down` los conserva; `down -v` los elimina. Mantén los volúmenes de los ejecutores separados de los del controlador y usa un proyecto de Compose distinto para cada worker.

Configura la identidad de Git y el acceso a GitHub dentro del entorno de ejecución:

```sh
docker compose exec garcon git config --global user.name "Your Name"
docker compose exec garcon git config --global user.email "you@example.com"
docker compose exec garcon gh auth login
```

## Actualizaciones {#updates}

El [instalador para Linux x86-64 y macOS en Apple Silicon](#linux-and-macos) instala la última versión estable. Para probar la [versión preliminar Canary](https://github.com/cfal/garcon/releases/tag/canary) continua, ejecuta

```sh
curl -q -fsSL https://raw.githubusercontent.com/cfal/garcon/main/install.sh | sh -s -- --canary
```

Los archivos de Canary se reemplazan in situ. Haz primero una copia de seguridad, vuelve a ejecutar el instalador del canal que hayas elegido en cada equipo y reinicia Garcon. Vuelve a ejecutar el comando de la versión estable para regresar a la estable.

Para despliegues de Docker repetibles, fija el controlador y los ejecutores a la misma etiqueta de imagen `sha-<full commit SHA>`. Actualízalos y reinícialos juntos; que coincidan las versiones de los paquetes no garantiza la compatibilidad del protocolo. Consulta [copias de seguridad y actualizaciones](/es/backups/) e [incorporación de ejecutores remotos](/es/executors/connect/).
