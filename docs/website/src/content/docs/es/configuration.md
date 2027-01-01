---
title: "Configuración del servidor"
description: "Consulta las opciones del servidor y del ejecutor de Garcon, las variables de entorno, los selectores de almacenamiento, las opciones de TLS y la precedencia de configuración."
---

Las opciones explícitas anulan las variables de entorno no vacías, que a su vez anulan los valores predeterminados. Las raíces de configuración relativas se resuelven desde el directorio de trabajo del proceso. Estos ejemplos asumen que los binarios están en tu `PATH`.

## Opciones del controlador {#controller-options}

```sh
garcon-controller --port 8080 --bind-address 127.0.0.1 \
  --project-base-dir /srv/repos
```

| Opción | Entorno | Finalidad |
| --- | --- | --- |
| `--port` | `GARCON_PORT` | Puerto de escucha; `0` selecciona un puerto disponible |
| `--bind-address` | `GARCON_BIND_ADDRESS` | Interfaz de escucha; loopback por defecto |
| `--base-path` | `GARCON_BASE_PATH` | Montaje en tiempo de ejecución para la interfaz, la API y los WebSockets |
| `--public-url` | `GARCON_PUBLIC_URL` | Base HTTP(S) externa para la incorporación y los metadatos de uso compartido |
| `--with-local-executor`, `--without-local-executor` | `GARCON_LOCAL_EXECUTOR` | Iniciar el worker Local administrado por defecto o desactivarlo para ejecución solo remota |
| `--executor-binary` | `GARCON_EXECUTOR_BINARY` | Ruta del worker Local; por defecto, el ejecutable junto al controlador |
| Solo entorno | `GARCON_MAX_SESSIONS` | Límite compartido de sesiones para ejecutores Local y remotos. Valor predeterminado: 50. Usa `0` para sesiones ilimitadas. Los pasos de flujos de trabajo esperan a que haya capacidad. |
| `--disable-auth` | `GARCON_DISABLE_AUTH` | Desactivar el inicio de sesión y la configuración inicial de la cuenta. Cualquier persona que pueda conectarse al servidor obtiene acceso completo |
| `--trust-proxy` | `GARCON_TRUST_PROXY` | Usar las direcciones de cliente reenviadas para los límites de solicitudes detrás de un [proxy de confianza](/es/deployment/#reverse-proxy) |
| `--config-dir` | `GARCON_CONFIG_DIR` | Raíz de configuración; por defecto, `~/.garcon` |
| `--workspace` | `GARCON_WORKSPACE` | Espacio de trabajo con nombre del controlador bajo la raíz de configuración |
| `--workspace-dir` | `GARCON_WORKSPACE_DIR` | Directorio explícito del espacio de trabajo del controlador |
| `--project-base-dir` | `GARCON_PROJECT_BASE_DIR` | Límite de acceso al sistema de archivos |

Usa `garcon-controller --help` para ver la lista completa de opciones de tu compilación instalada. Una ruta base necesita un reinicio, no recompilar los recursos. Su URL pública debe usar la misma ruta. Los selectores de espacio de trabajo configuran solo el almacenamiento del controlador, no la detección de la CLI ni el estado de los workers.

## Opciones del ejecutor {#executor-options}

Empieza con `garcon-executor`. Usa la misma convención de raíz de configuración y un `--project-base-dir` explícito. Elige una dirección: una credencial de entorno `GARCON_CONTROLLER_URL` para conexión saliente, o `--listen <port>` para un receptor del worker.

| Opción | Uso |
| --- | --- |
| `GARCON_CONTROLLER_URL` | URL completa y privada de conexión al controlador; no es una opción de argv |
| `--listen` | Puerto de escucha del worker |
| `--bind-address` | Interfaz para un worker que escucha conexiones |
| `--tls-cert`, `--tls-private-key` | Ambos obligatorios para TLS directo en el receptor |
| `--no-tls` | Transporte externo explícito en texto plano, para despliegues con proxy protegido o red privada |
| `--allow-unverified-tls` | Desactiva la verificación del certificado externo para un worker que inicia la conexión; prefiere un certificado de confianza correcto |
| `--advertise-url` / `GARCON_EXECUTOR_ADVERTISE_URL` | Endpoint público completo del worker; no activa TLS en el receptor |

No combines archivos TLS con `--no-tls`. Un worker que inicia la conexión rechaza `--no-tls` con una URL de controlador `wss:`. Toda conexión sigue requiriendo autenticación de Noise. Consulta los [procedimientos de conexión](/es/executors/connect/) antes de componer una definición de servicio.

## Ejecutables nativos y entorno {#native-executables-and-environment}

| Entorno | Integración |
| --- | --- |
| `CLAUDE_BINARY` | Ejecutable de Claude Code |
| `GARCON_CODEX_CLI` | Ejecutable de Codex |
| `GARCON_ANTIGRAVITY_BINARY` | CLI de Google Antigravity. Si un programa intermediario intercepta los comandos de ACP, indica la ruta absoluta de `agy` en el ejecutor. |
| `GARCON_ANTIGRAVITY_AUTH_METHOD` | `oauth-personal`, `gemini-api-key` o `agent-platform` (`oauth-personal` cubre cuentas de empresa) |
| `GEMINI_API_KEY` | Clave de API de Antigravity |
| `GARCON_CURSOR_BINARY` | Ejecutable de Cursor Agent |
| `CURSOR_API_KEY` | Clave de API nativa de Cursor |
| `AMP_BINARY` | Ejecutable de Amp |
| `FACTORY_BINARY` | Ejecutable de Factory Droid |
| `GARCON_FX_BINARY` | Ejecutable de Vercel fx en el ejecutor seleccionado |
| `GARCON_PI_BINARY`, `PI_BINARY` | Ejecutable de Pi |
| `PI_CODING_AGENT_DIR` | Configuración y datos de Pi; por defecto, `~/.pi/agent` |
| `PI_CODING_AGENT_SESSION_DIR` | Directorio de sesiones nativas de Pi |
| `GARCON_TERMINAL_SHELL` | Shell del terminal |

Configúralas en el equipo o contenedor de ejecución. No configuran otro ejecutor a través del controlador. Los perfiles de proveedores y el inicio de sesión nativo de los agentes tienen una propiedad separada; consulta [credenciales entre equipos](/es/executors/providers/).

## Detección de la CLI {#cli-discovery}

`--config-dir` selecciona la raíz local. `--runtime controller|executor|auto` selecciona el rol local autenticado. `--executor local|<uuid>` selecciona un destino de ejecución a través de ese origen. Un ID de ejecutor no es un selector de entorno de ejecución ni una URL HTTP remota.

Cuando ambos roles tienen un endpoint local, especifica uno explícitamente. Consulta las [reglas de conexión de la CLI](/es/cli-reference/#connection-rules) para ver las rutas de los endpoints y la selección automática.

## Preferencias del navegador {#browser-preferences}

Las preferencias de interfaz y de atajos son locales del navegador. Los proveedores, la automatización, las asignaciones de ejecutores y otros ajustes del servidor se comparten a través del espacio de trabajo del controlador o del almacén de configuración, según corresponda. Consulta la [referencia de Configuración](/es/settings/) en lugar de intentar codificar las preferencias de la interfaz como opciones del servidor.
