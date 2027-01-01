---
title: Referencia de la CLI
description: Opciones del controlador, del ejecutor y de garcon-cli, sintaxis de comandos y ejemplos.
---

`garcon-cli` controla chats normales de Garcon a través de un servidor que ya está en ejecución. Los chats iniciados o reanudados desde la CLI siguen visibles en la SPA con sus herramientas, solicitudes de permisos, transcripción, cola y controles de Detener. Un script puede solicitar aprobación en un turno iniciado desde la CLI. Solo una persona que use el navegador puede decidir. Si la autenticación está activada, primero debe iniciar sesión.

Los ejemplos usan los binarios nativos por su nombre: `garcon-controller`, `garcon-executor` y `garcon-cli`. Los paquetes de la versión los incluyen en `bin/`; `bun run rust:build` desde un checkout del código fuente los coloca en `target/release/`. Ninguno necesita Bun en tiempo de ejecución. `garcon-controller` ejecuta el `garcon-executor` que está junto a él como su ejecutor Local; el mismo binario es el worker remoto.

## Evaluador de Python {#python-evaluator}

El controlador evalúa los [flujos de trabajo](workflow-engine.md) incluso cuando Local está desactivado. El ejecutor de origen evalúa los [scripts de chat](garcon-script.md) y los scripts productores de señales. El evaluador está integrado en ambos hosts, incluido el [ejecutor independiente de Linux](executor/static-linux.md). No necesitas instalar un evaluador separado ni Python del sistema.

En cada pasada, el host inicia una copia nueva y confinada de su propio ejecutable con el único argumento privado `--script-worker`. Garcon suministra la solicitud por la entrada estándar privada y lee la respuesta de la salida estándar. Deja este modo a Garcon. Ejecuta `garcon-controller --licenses` o `garcon-executor --licenses` para mostrar los avisos de terceros.

Si la evaluación no está disponible, comprueba la suma de comprobación y los permisos del ejecutable del host afectado. Confirma que el servicio puede iniciar su propio ejecutable y aplicar el aislamiento de procesos. Reinicia el host afectado después de las reparaciones para repetir la sonda. Para los scripts de chat y las señales, comprueba también que el ejecutor esté listo y que la conexión masiva funcione. Revisa cualquier efecto desconocido antes de reintentar.

## Configuración del servidor {#server-configuration}

```bash
garcon-controller --port 8080 --bind-address 127.0.0.1 \
  --project-base-dir /path/to/repos
```

Opciones y variables de entorno comunes:

- `GARCON_PORT` / `--port`: puerto de escucha. Usa `0` para un puerto aleatorio.
- `GARCON_BIND_ADDRESS` / `--bind-address`: dirección de vinculación del servidor.
- `GARCON_BASE_PATH` / `--base-path`: montaje de URL para la aplicación web, la API y los WebSockets. Por defecto, la raíz del origen; requiere un reinicio, no recompilar.
- `GARCON_PUBLIC_URL` / `--public-url`: URL base HTTP(S) externa para la incorporación de ejecutores y los metadatos de páginas compartidas. Su ruta debe coincidir con la ruta base configurada.
- `GARCON_LOCAL_EXECUTOR` / `--with-local-executor`, `--without-local-executor`: si el controlador ejecuta Local como un proceso hijo `garcon-executor` administrado (activado por defecto). Sin él, Local aparece como no disponible y los chats se ejecutan en ejecutores remotos.
- `GARCON_EXECUTOR_BINARY` / `--executor-binary`: el binario del worker Local (por defecto: `garcon-executor` junto al controlador; no se busca en `PATH`). Un binario ausente hace fallar el inicio.
- `GARCON_MAX_SESSIONS` establece el límite de sesiones de todo el controlador entre ejecutores Local y remotos. El valor predeterminado es 50. Establécelo en `0` para sesiones ilimitadas. Los [pasos de flujos de trabajo](workflow-engine.md#session-capacity) esperan solo cuando necesitan iniciar una sesión de agente nueva. Reanudar una sesión existente omite esta comprobación.
- `GARCON_TRUST_PROXY` / `--trust-proxy`: usa `X-Forwarded-For` y `X-Real-IP` para las direcciones de cliente en los límites de solicitudes. Establécelo solo detrás de un proxy que sobrescriba esos encabezados.
- `GARCON_CONFIG_DIR` / `--config-dir`: directorio base de configuración. Por defecto, `~/.garcon` a partir de `HOME`; Windows usa `%USERPROFILE%\.garcon` e ignora `HOME`.
- `GARCON_WORKSPACE` / `--workspace`: espacio de trabajo con nombre bajo el directorio de configuración.
- `GARCON_WORKSPACE_DIR` / `--workspace-dir`: directorio explícito del espacio de trabajo.
- `GARCON_PROJECT_BASE_DIR` / `--project-base-dir`: límite de acceso al sistema de archivos.
- `GARCON_TERMINAL_SHELL`: shell usado por las sesiones de terminal.
- `CLAUDE_BINARY`, `AMP_BINARY`, `FACTORY_BINARY`: sobrescrituras de las CLI nativas.
- `GARCON_CODEX_CLI`: ejecutable de Codex en este ejecutor, incluido el inicio de sesión por dispositivo. Por defecto, `codex` en el `PATH` del servicio (`codex.exe` en Windows). App-server requiere Codex 0.180.0 o posterior.
- `GARCON_CURSOR_BINARY`: sobrescritura de la CLI de Cursor Agent.
- `GARCON_FX_BINARY`: sobrescritura de la CLI del agente de programación Vercel fx en el ejecutor seleccionado. Por defecto, `fx` en PATH. Consulta [Vercel fx](fx.md).
- `CURSOR_API_KEY`: clave de API de Cursor Agent para las sesiones nativas.
- `GARCON_ANTIGRAVITY_BINARY`: sobrescritura de la CLI de Antigravity (`agy`); por defecto, `agy` en `PATH`. Si un programa intermediario intercepta los comandos de ACP, indica la ruta absoluta del binario `agy` del ejecutor.
- `GARCON_ANTIGRAVITY_AUTH_METHOD`: método de inicio de sesión de Antigravity: `oauth-personal`, `gemini-api-key` o `agent-platform`. Por defecto, `gemini-api-key` cuando `GEMINI_API_KEY` está definida; en caso contrario, `oauth-personal`. `oauth-business` ya no es compatible; usa `oauth-personal` para cuentas de empresa.
- `GEMINI_API_KEY`: clave de API de Gemini para las sesiones de Antigravity. Consulta [Antigravity](antigravity.md).
- `GARCON_PI_BINARY` / `PI_BINARY`: ejecutable de Pi en este ejecutor. El chat, las consultas únicas y la detección de modelos usan la misma sobrescritura o `pi` en el `PATH` del servicio. La CLI de referencia es Pi 1.12.0; Garcon no instala el SDK de Pi.
- `PI_CODING_AGENT_DIR`: directorio de configuración y datos de Pi en este ejecutor (por defecto: `~/.pi/agent`).
- `PI_CODING_AGENT_SESSION_DIR`: sobrescritura opcional solo para el directorio de sesiones.

Para Codex y Pi, un nombre de ejecutable sin ruta usa `PATH`. Una ruta relativa como `./tools/codex` es relativa al directorio de trabajo del servicio del ejecutor, no al proyecto del chat ni al directorio de inicio de sesión.

Los envoltorios de Pi deben esperar a que `pi --list-models` termine antes de salir. Los envoltorios y las extensiones deben detener sus procesos auxiliares antes de volver. En POSIX, Garcon detiene el grupo de procesos de Pi, pero no los procesos auxiliares que lo han abandonado. En Windows, Garcon no puede detener de forma fiable un proceso auxiliar después de que su proceso principal salga. En cualquiera de las dos plataformas, un proceso auxiliar superviviente que mantenga abiertas la salida estándar o la salida de errores de Pi puede hacer que la detección agote el tiempo de espera tras 20 segundos.

Ejecuta `garcon-controller --help` para ver la lista completa de opciones del servidor.

Las opciones explícitas tienen prioridad sobre las variables de entorno; los valores de entorno no vacíos tienen prioridad sobre los valores predeterminados. El controlador, el ejecutor y la CLI comparten `--config-dir` / `GARCON_CONFIG_DIR`, con `~/.garcon` por defecto. Las raíces relativas se resuelven desde el directorio de trabajo del proceso. Las opciones de espacio de trabajo configuran solo el almacenamiento del controlador, no la detección de la CLI ni el almacenamiento de los ejecutores.

## Despliegues con prefijo de ruta {#path-prefix-deployments}

Una misma aplicación precompilada funciona en `/`, `/garcon/` o un montaje anidado como `/tools/garcon/`. Configura el controlador al inicio:

```bash
garcon-controller --base-path /tools/garcon \
  --public-url https://garcon.example.com/tools/garcon/
```

El prefijo debe empezar por `/` y contener solo letras sin escapar, dígitos, puntos, guiones, guiones bajos, tildes y separadores `/`. Los segmentos vacíos y de punto se rechazan. Una sola barra final se normaliza; `/` selecciona el montaje raíz. El montaje sin barra redirige a su URL con barra final, conservando la consulta. Las solicitudes fuera del montaje configurado devuelven 404.

Sirve la compilación de producción a través de Garcon, no con `vite preview` ni un servidor estático genérico: Garcon suministra el montaje en tiempo de ejecución en el arranque del HTML. Los recursos con hash se sirven sin cambios.

Los proxies inversos deben conservar el prefijo y reenviar los upgrades de WebSocket y los subprotocolos para `/ws` y `/ws/browser-preview`. Permite dos conexiones simultáneas por cliente que visualiza. Si el chat funciona pero las vistas previas del navegador siguen reconectándose, comprueba la segunda ruta y sus encabezados `Upgrade`. Mantén los encabezados fuera de los registros de acceso, porque llevan autenticación y tickets de un solo uso.

Por ejemplo, un `location /tools/garcon/` de nginx con `proxy_pass http://127.0.0.1:8080` (sin barra final) reenvía la ruta original. No elimines el prefijo ni reescribas los cuerpos de respuesta. Los encabezados reenviados nunca determinan el montaje. Configura el esquema y el host externos con `--public-url` cuando TLS termina en un nivel anterior.

El montaje se aplica al HTTP público y a los WebSockets, no al endpoint privado de la CLI. La puerta de enlace privada de la CLI del ejecutor y su receptor independiente no cambian. Los despliegues asumen una instancia de Garcon por servidor u origen; los prefijos de URL no aíslan el almacenamiento del navegador. Cuando muevas una instalación existente a otro prefijo, cierra sus pestañas y borra el registro antiguo del service worker y los datos del sitio antes de volver a abrirla. Esto también borra las preferencias y los borradores locales del navegador, pero no los chats del lado del servidor.

## Conexiones de ejecutores {#executor-connections}

Establece `--base-path /garcon` junto con `--public-url https://controller.example.com/garcon/` (o las variables de entorno correspondientes) en un controlador con proxy. La opción tiene prioridad; la ruta base se conserva al generar `wss://controller.example.com/garcon/executor/<id>`. Sin configuración, el `Host` validado de la solicitud de gestión autenticada y el esquema HTTP(S) real permiten sugerir una dirección cuando es posible. No se usan encabezados reenviados. Esto no puede inferir la terminación TLS externa ni la reescritura de rutas del proxy: configúralas explícitamente. Una URL completa guardada manualmente en un ejecutor sobrescribe el valor predeterminado generado. No se genera ninguna URL de ejemplo, y Copiar está desactivado para direcciones no utilizables o WS sin la opción explícita de no usar TLS. Cambiar la base pública no rota los secretos de los ejecutores. Las ediciones de la política TLS conservan la URL pública heredada. En solicitudes PATCH de conexión, omite `connectionUrl` para conservar la dirección y el secreto actuales; una URL explícita establece una sobrescritura. Cambiar la dirección de conexión (entrante o saliente) requiere una URL explícita.

Añade ejecutores desde el cuadro de diálogo de Ejecutores o con los comandos de gestión de la CLI que se indican abajo. Para un ejecutor que se conecta al controlador, suministra la URL completa generada mediante `GARCON_CONTROLLER_URL`. Usa un archivo de entorno privado del servicio o un gestor de secretos, no una asignación literal en el historial del shell. Por ejemplo, lee un archivo con modo 0600 en el entorno:

```bash
GARCON_CONTROLLER_URL="$(cat /private/controller-connection-url)" \
garcon-executor \
  --config-dir "$HOME/.garcon" --project-base-dir /path/to/repos
```

El valor es una URL `wss://...#secret=...`. `--connect` ya no se acepta. El worker consume la variable antes del inicio del entorno de ejecución y excluye su valor de los entornos de los procesos hijos de proveedores y PTY. Los PTY reciben explícitamente una variable vacía porque su lanzador nativo hereda las variables omitidas de sus sobrescrituras de entorno. Los procesos privilegiados aún pueden inspeccionar el entorno inicial, o los diagnósticos pueden conservarlo.

Para un controlador que se conecta a un worker, inicia un receptor TLS:

```bash
garcon-executor --listen 19781 --bind-address 0.0.0.0 \
  --tls-cert /private/fullchain.pem --tls-private-key /private/key.pem \
  --config-dir "$HOME/.garcon" \
  --project-base-dir /path/to/repos
```

Como alternativa, usa `--no-tls` en lugar de ambas opciones de TLS detrás de un proxy TLS con control de acceso, o en una red privada de confianza. Nunca combines los modos. Los pares de certificado y clave incompletos, ilegibles, no válidos o no coincidentes hacen fallar el inicio. Los certificados se cargan al inicio; reinicia el worker para cargar los archivos renovados.

`--advertise-url wss://worker.example.com/executor` establece el endpoint público completo; sobrescribe `GARCON_EXECUTOR_ADVERTISE_URL` y no cambia el TLS del receptor. Las rutas y consultas del proxy se conservan. La salida rutinaria de inicio no contiene secretos. Revela explícitamente la credencial existente del receptor y luego pégala en el editor:

```bash
garcon-executor connection-url --config-dir "$HOME/.garcon" \
  --advertise-url wss://worker.example.com/executor
```

Este comando no inicia un worker ni crea o rota una credencial. Su salida estándar es sensible. Sustituye las direcciones de vinculación comodín por un nombre de host accesible. Una URL `ws:` revelada requiere `--no-tls`; un worker que inicia la conexión también necesita `--no-tls` para una URL de controlador `ws:`, y rechaza esa opción con una URL de controlador `wss:`.

Un controlador y un ejecutor pueden ejecutarse simultáneamente bajo la misma raíz de configuración. Cada rol tiene su propio bloqueo exclusivo; dos controladores o dos workers no pueden compartir el almacenamiento del mismo rol. Los datos del espacio de trabajo del controlador y los datos del worker permanecen separados, así que cambiar de rol no sobrescribe ninguno. Las credenciales del worker y los datos de proveedores se guardan en `<config-dir>/executor`; este directorio está reservado para el almacenamiento del ejecutor, no para un espacio de trabajo del controlador. Usa raíces separadas para workers independientes. El almacenamiento predeterminado existente de los workers no cambia. Sustituye un antiguo `--workspace-dir /root/executor` por `--config-dir /root`, no por `--config-dir /root/executor`. Para un directorio de datos personalizado, mueve su contenido bajo el directorio `executor` de la nueva raíz mientras el worker está detenido.

Configura las reglas de CLI para el ejecutor en el controlador en **Configuración >
Servidor > Ejecutores**. El enlace **Permisos** de cada fila remota abre sus reglas de Script
y sus reglas de CLI. El valor predeterminado integrado para un worker nuevo son las reglas de CLI Desactivado, y
**Valores predeterminados** en los mismos ajustes establece lo que reciben los ejecutores nuevos. Solo lectura permite
metadatos de chat, transcripciones, lectura de tickets y lectura de programaciones. Privilegiado permite
todas las acciones excepto Mantenimiento del espacio de trabajo y desactiva la administración de ejecutores.
Admin permite todas las acciones. Personalizado establece cada acción en Permitir o Denegar.
Elige un ámbito independientemente para Script y CLI. **Solo este ejecutor** limita
los destinos, las listas y las búsquedas al origen autenticado. **Acceso directo a otros ejecutores**
añade ID de chat o de ejecutor conocidos en cualquier ejecutor, incluido Local. **Todos los ejecutores, incluida la búsqueda
compartida** también cubre listas y búsquedas entre ejecutores y programaciones compartidas.
Local usa la CLI privada de operador del controlador y no tiene reglas remotas ni
interruptor de administración. Entonces un shell normal en ese worker puede usar la
misma raíz, sin un UUID de entorno de ejecución:

```bash
GARCON_CONFIG_DIR="$HOME/.garcon" garcon-cli list agents
# Explicit flags override the environment:
garcon-cli --config-dir "$HOME/.garcon" --runtime executor list agents
```

**Permitir la administración de ejecutores** es un interruptor independiente y está desactivado por defecto. No tiene efecto mientras las reglas de CLI están en Desactivado. La administración confía a la cuenta del sistema operativo del worker la configuración de ejecutores, las credenciales de conexión y la asignación de perfiles de proveedores existentes a Local u otros ejecutores. No puede cambiar los permisos de CLI ni de Script. Desactivar cualquiera de los dos permisos cancela la autorización temporal de CLI antigua sin detener el worker ni sus agentes en ejecución. Las credenciales de proveedores ya divulgadas a un worker no se pueden retirar revocando una asignación.

Los terminales y subprocesos de proveedores iniciados por el worker heredan la raíz de configuración y `GARCON_RUNTIME=executor`. Los shells normales usan por defecto la selección automática, descrita abajo. Un permiso se aplica a la cuenta del sistema operativo del worker, no a un chat o script individual. Una cuenta con los permisos adecuados y ámbito de todos los ejecutores puede ejecutar agentes y responder a solicitudes de permiso de proveedores en otros hosts. Un sandbox de proveedor puede denegar de forma independiente el acceso al endpoint local de la CLI.

Toda conexión de ejecutor requiere [cifrado Noise NNpsk0](./executor/transport.md) tanto en `ws:` como en `wss:`. El módulo Rust `noise_ws` de `garcon-link` negocia claves nuevas en cada reconexión. Garcon autentica la conexión nueva antes de intercambiar tráfico de aplicación. No hay alternativa en texto plano. Actualiza el controlador y todos los workers juntos. Las pruebas vectoriales, de interoperabilidad y de integración no sustituyen a una auditoría de seguridad.

Los ejecutores remotos usan dos sockets a la misma URL configurada: control principal y tráfico de la conexión masiva asociada. Los proxies deben permitir ambos upgrades simultáneos. La pérdida de la conexión masiva no detiene los turnos nativos ni marca como sin conexión una conexión principal sana. La columna `BULK` y el panel de detalles de la lista de ejecutores informan de la conexión masiva por separado. El contenido de archivos, la mayoría de las operaciones de Git, la importación de historial y las operaciones grandes de la CLI esperan hasta 20 segundos a la conexión masiva dentro de su plazo existente; nunca recurren a Local ni a la conexión principal. El contexto de la CLI, los recibos de turno, Detener y las decisiones de permisos permanecen en la conexión principal con un límite de RPC codificado de 64 KiB. Si la salida de un recibo correcto supera el límite, se recorta conservando el tramo final con un aviso y `completeness: best-effort`; el resultado terminal y la transcripción conservada permanecen intactos. Otras operaciones reenviadas conservan sus límites de solicitud de 1 MiB y de respuesta de 8 MiB. Una respuesta de mutación no entregable sigue siendo un resultado desconocido, no un permiso para reintentar. Consulta [Transporte del ejecutor](./executor/transport.md).

La verificación de certificados WSS está activada por defecto. **Permitir certificados TLS sin verificar** en el editor de un ejecutor saliente, o `--allow-unverified-tls` en un worker que inicia la conexión, desactiva explícitamente solo la verificación del certificado externo. Noise sigue requiriendo el secreto compartido. Las conexiones sin TLS requieren la casilla independiente **Permitir conexión sin TLS (ws://)** o la opción `--no-tls`. Los metadatos HTTP y el momento del tráfico siguen visibles sin TLS externo; Noise protege la carga útil de ejecución, no la interfaz del navegador ni otras rutas HTTP.

Actualiza el controlador y los workers juntos. Las cargas útiles de configuración y gestión de ejecutores ahora usan `noTls`, en lugar de `allowInsecureDevelopment`; las entradas de ejecutor almacenadas deben usar el campo nuevo antes del inicio. Las opciones de inicio antiguas se rechazan, no se tratan como alias. La configuración general de TLS HTTP del controlador no cambia.

Las URL de conexión son credenciales. Su fragmento `#secret` se elimina antes de conectar con el endpoint de ejecución y nunca se envía en los encabezados HTTP, la consulta ni el subprotocolo de WebSocket del upgrade. La API de gestión autenticada sigue transportando descriptores completos; protege el acceso del navegador al controlador con HTTPS o una red privada de confianza. Mantén la URL en privado: el contenido del portapapeles, el historial del shell, los argumentos de procesos y la salida de incorporación capturada pueden exponerla localmente. Las credenciales de receptor almacenadas y la configuración de ejecutores del controlador requieren permisos de archivo privados. Usa un secreto aleatorio independiente de 32 bytes para cada ejecutor; no se admiten contraseñas elegidas por personas. En caso de incidente de seguridad, restringe el acceso por red y revoca primero el acceso de CLI del espacio de trabajo. Desactivar un ejecutor o cambiar su conexión requiere que el trabajo esté inactivo; detén el trabajo nativo cuando sea necesario, luego desactívalo y sustituye su credencial en ambos extremos antes de reconectar. Consulta [revocación de credenciales](./security.md#connection-credentials-and-revocation). Los diagnósticos rutinarios de conexión y las respuestas de la lista de ejecutores omiten las credenciales.

## Gestión de ejecutores {#executor-management}

`garcon-cli executor` configura el controlador en ejecución. No instala ni inicia procesos worker. Ejecuta `garcon-executor` con `GARCON_CONTROLLER_URL` o `--listen <port>` para iniciar un worker. Cada comando funciona a través del HTTP directo del controlador y de una puerta de enlace de ejecutor autorizada. Mantén los mismos selectores explícitos `--config-dir` y `--runtime` al dar seguimiento a una mutación.

```bash
garcon-cli executor list --json
garcon-cli executor create --label 'Build executor' --direction executor-connects \
  --advertise-url 'wss://controller.example.com/executor/{executorId}' --json
garcon-cli executor connection <executor-id> --output ./worker-connection.txt
garcon-cli executor create --label 'Listening worker' --direction controller-connects \
  --connection-url - < ./listener-connection.txt
garcon-cli executor update <executor-id> --label 'Build worker'
garcon-cli executor wait <executor-id> --ready --timeout 60 --json
garcon-cli executor providers --json
garcon-cli executor assign-provider <executor-id> --provider existing-profile
garcon-cli executor unassign-provider <executor-id> --provider existing-profile
garcon-cli executor disable <executor-id>
garcon-cli executor enable <executor-id>
garcon-cli executor delete <executor-id>
```

Los ID de ejecutor son UUID; las etiquetas no son selectores. Las etiquetas nuevas y los cambios de nombre deben ser únicos, sin distinguir mayúsculas ni espacios circundantes, incluidos los ejecutores desactivados; `Local` está reservado. Los duplicados existentes siguen siendo legibles y se pueden renombrar. `show`, `wait` y las asignaciones de proveedores también aceptan `local`. La asignación de proveedores usa un ID de perfil existente exacto; no crea perfiles, no acepta claves de API ni cambia el inicio de sesión nativo. La lista de gestión `providers` muestra todos los perfiles existentes y sus ID de ejecutor asignados, a diferencia del catálogo de ejecución con ámbito de ejecutor de `list providers`.

La creación entrante hereda la URL pública del controlador por defecto. Un `--advertise-url` opcional suministra una sobrescritura alcanzable y sin secretos por ejecutor; el literal `{executorId}` se expande de forma atómica antes de guardar, conservando rutas de proxy y cadenas de consulta arbitrarias. Las URL generadas no se guardan. Las solicitudes en el receptor web pueden recurrir a su Host validado como sugerencia. La autoridad HTTP interna del receptor privado de la CLI no es una dirección pública. Las solicitudes reenviadas de la CLI no tienen Host público: sin una sobrescritura explícita requieren `GARCON_PUBLIC_URL` / `--public-url` en el controlador, tanto para la creación como para el revelado de `connection`. En caso contrario, fallan con un error de configuración en lugar de devolver una dirección sintética. La creación saliente toma la URL completa de credenciales del worker que escucha. La CLI imprime solo el ID nuevo; la respuesta de la API de creación autenticada también contiene el descriptor de conexión sensible que usa la incorporación del navegador. Guardar la configuración no garantiza que el worker esté listo. Usa por separado la espera limitada a que esté listo. Esa espera reintenta fallos transitorios de lectura dentro de su tiempo de espera original, pero se detiene si se pierde la autoridad, si cambia el controlador, si las respuestas están mal formadas o si falta el ejecutor o está desactivado.

`update` acepta un cambio de etiqueta o de conexión. Las ediciones de conexión requieren un `--connection-url` completo, `--direction` y `--no-tls true|false` explícito. `--allow-unverified-tls true|false` se aplica solo al TLS saliente. Ninguna de las dos opciones de exclusión de TLS desactiva la autenticación de Noise. Cambiar el conector de un ejecutor activo o eliminarlo puede fallar con un conflicto de uso; ningún comando fuerza la detención del trabajo. La eliminación deja las referencias guardadas como no disponibles y no elimina los datos del worker.

Las URL de conexión son secretos. `connection` revela una explícitamente; `--output` escribe un archivo privado nuevo de forma atómica y se niega a sobrescribir. `--connection-url -` acepta una URL UTF-8 acotada desde la entrada estándar para que no tenga que aparecer en los argumentos del proceso. Evita registrar la salida del revelado en transcripciones de agentes. La salida normal de list/create/update omite las credenciales. La asignación de proveedores puede divulgar las credenciales de un perfil a la ejecución posterior en el destino; quitarla no permite retirar las claves divulgadas.

Los llamadores remotos necesitan acceso normal de CLI al espacio de trabajo para la lista de ejecutores sin datos sensibles, y el permiso de administración independiente para las operaciones administrativas y la lista global de asignación de proveedores. Cambia las reglas de CLI y la administración desde el enlace **Permisos** de un ejecutor remoto en **Configuración > Servidor > Ejecutores**. Las opciones de permiso heredadas solo se aplican en el receptor privado del controlador antes de guardar una política explícita. Un llamador puede cambiar el nombre de su propio ejecutor, pero debe usar el controlador u otro ejecutor autorizado para cambiar su conexión, desactivarlo o eliminarlo. Los workers nuevos no pueden crear sus propios permisos.

Las solicitudes de mutación no se reintentan automáticamente. Un tiempo de espera agotado, una CLI interrumpida, una respuesta no válida o un error del servidor después del envío pueden significar que el guardado se realizó correctamente. Las validaciones definitivas y los rechazos previos al envío conservan sus errores originales. Inspecciona los ejecutores y las asignaciones de proveedores antes de reintentar, especialmente la creación, que genera un UUID nuevo por cada solicitud. `--json` emite un resultado JSON; los diagnósticos van a stderr. Ctrl-C sale con 130 sin afirmar que se revirtió. Un destino sin conexión sigue siendo configurable a través de un origen sano.

## Destinos de ejecución {#execution-targets}

`--executor local|<uuid>` selecciona dónde se ejecuta un chat nuevo. También limita los catálogos de `list` (excepto los prompts y scripts de todo el espacio de trabajo) y `lookup-native-session`. Omitirlo conserva el valor predeterminado del origen autenticado: Local a través del controlador, o el ejecutor de origen a través de su puerta de enlace. La selección requiere acceso normal de CLI al espacio de trabajo, no el permiso de gestión administrativa.

```bash
garcon-cli executor list --json
garcon-cli list models --executor <executor-id> --agent codex --json
garcon-cli start-async --executor <executor-id> --cwd /srv/project \
  --agent codex --model <model-id> 'Review the changes'
garcon-cli --runtime executor start --executor local --cwd /srv/controller-project \
  --agent codex --model <model-id> 'Review the controller project'
garcon-cli lookup-native-session <native-session-id> --executor <executor-id>
```

`--runtime` selecciona el origen autenticado; `--executor` nunca cambia esa conexión ni su autoridad. La resolución de modelos y proveedores y la creación de chats usan el mismo destino seleccionado. Los destinos desconocidos o no disponibles fallan sin recurrir a otro ejecutor.

Los inicios entre ejecutores requieren un `--cwd` absoluto explícito en el ejecutor de destino. La CLI lo envía sin cambios, incluidas las rutas de unidad y UNC de Windows; no expande `~`, no normaliza rutas remotas ni las comprueba contra el sistema de archivos de la propia CLI. El destino valida su propio límite de sistema de archivos. Los inicios del mismo origen conservan la validación y la canonicalización locales del directorio, incluso cuando `--executor` es explícito.

`resume`, `resume-async`, `fork` y los demás comandos de chats existentes conservan el ejecutor guardado del chat y rechazan `--executor`. La selección de destino no mueve los chats.

## Prompts programados {#scheduled-prompts}

`schedule` gestiona las mismas definiciones propiedad del controlador que **Prompts programados** en el navegador. Funciona a través del HTTP directo del controlador y de puertas de enlace de ejecutor autorizadas, sin el permiso de gestión de ejecutores.

```sh
garcon-cli schedule list --json
garcon-cli schedule show <schedule-id> --json
garcon-cli schedule history [schedule-id] --limit 50 --json
garcon-cli schedule create --definition - --json < definition.json
garcon-cli schedule update <schedule-id> --definition - --expected-revision 7 --json < definition.json
garcon-cli schedule disable <schedule-id> --expected-revision 8 --json
garcon-cli schedule enable <schedule-id> --expected-revision 9 --json
garcon-cli schedule delete <schedule-id> --expected-revision 10 --json
```

Los ID son UUID exactos de programación, no nombres ni ID de chat. Lee la revisión de la colección desde `list` o `show`; update, enable, disable y delete la requieren explícitamente. La creación acepta un `--expected-revision` opcional y, en caso contrario, lee una línea base antes de enviar una sola vez. La revisión cero es válida. Las ejecuciones programadas, la reconciliación de ejecuciones perdidas y las ediciones no relacionadas también avanzan la revisión de la colección, por lo que un conflicto requiere una lectura nueva y una decisión nueva deliberada, no volver a aplicar los cambios automáticamente. Incluso una lectura puede reconciliar ocurrencias perdidas.

`--definition` acepta JSON en línea o `-` para la entrada estándar en el host de la CLI. Prefiere la entrada estándar para el texto privado de los prompts. Ambas entradas están limitadas a 256 KiB de JSON UTF-8 válido; la solicitud de mutación codificada está limitada a 512 KiB. Los campos desconocidos se rechazan. Los campos de definición son `name` (opcional), `schedule`, `target` y `prompt`. Los campos de registro almacenado como `id`, `enabled`, `nextRunAt` y `createdAt` no se pueden suministrar. Las definiciones no son instantáneas: update reemplaza una definición, conservando su ID, su hora de creación y su estado de pausa, no toda la colección.

Una definición de chat existente (sustituye el ID de chat de ejemplo):

```json
{
  "name": "Daily status",
  "schedule": {
    "type": "recurring",
    "firstRunAtUtc": "2099-01-01T09:00:00.000Z",
    "intervalMinutes": 1440,
    "endAtUtc": null
  },
  "target": {
    "type": "existing-chat",
    "chatId": "1000000000000001",
    "busyBehavior": "skip"
  },
  "prompt": "Report the current status."
}
```

Un destino de chat existente usa el ejecutor de ese chat y su cwd confirmado actual, nunca el origen de la CLI. `busyBehavior` es obligatorio: `queue` admite la entrada en cola normal del proceso local y `skip` descarta una ocurrencia mientras el chat está ocupado. Si el último elemento de la cola apunta a un agente, ejecutor, carpeta o ajustes de ejecución diferentes, una ocurrencia programada falla sin cambiar la propiedad. Los destinos literales y de Shell capturan el agente, la época de propiedad y el modelo. Las ediciones del mismo chat conservan esa protección; vuelve a crear la programación de forma explícita si cambias de modo. El espacio en blanco literal y el texto que empieza por barra se conservan, y la entrada programada nunca invoca comandos de la aplicación del editor de mensajes.

Un chat único nuevo de Shell Notes (sustituye la ruta del proyecto):

```json
{
  "schedule": { "type": "once", "runAtUtc": "2099-01-01T09:00:00.000Z" },
  "target": {
    "type": "new-chat",
    "executorId": "local",
    "agentId": "shell",
    "projectPath": "/absolute/project/path",
    "model": "notes",
    "apiProviderId": null,
    "modelEndpointId": null,
    "modelProtocol": null,
    "permissionMode": "default",
    "thinkingMode": "none",
    "agentSettingsById": {
      "shell": { "ownerId": "shell", "schemaVersion": 1, "values": {} }
    },
    "tags": [],
    "preambleChoice": { "mode": "defaults" },
    "chatTitleTemplate": "Scheduled note {{current_date}}"
  },
  "prompt": "Synthetic scheduled note"
}
```

Los destinos de chat nuevo requieren un `executorId` explícito, ya sea `local` o un UUID de ejecutor, incluso a través de la propia puerta de enlace de ese ejecutor. No se infiere ningún valor predeterminado de ejecución.
Descubre los valores exactos de proveedor, agente, modelo y ajustes antes de construir otros destinos. `projectPath` debe ser absoluto en el host de destino, incluso cuando se dirige a otro ejecutor. Las rutas se envían sin cambios: no hay `realpath` local, expansión de `~` ni interpretación en el controlador de una ruta del worker. El destino debe estar listo al crear o actualizar una definición de chat nuevo para que el controlador pueda validar los modos de ejecución, la existencia del proyecto y las reglas de selección automática. Las lecturas, enable, disable y delete no necesitan un destino listo; un origen de puerta de enlace desconectado sigue sin poder acceder al controlador y nunca recurre a Local.

Las horas deben ser cadenas UTC canónicas y alineadas al minuto que terminen en `:00.000Z`, con la primera ejecución al menos en el minuto siguiente del controlador. Los intervalos de recurrencia son minutos enteros de 1 a 5 256 000 (3650 días); `endAtUtc` es inclusivo o nulo. Las actualizaciones requieren una programación futura completa, incluso para tareas pausadas vencidas. No se aceptan fechas relativas, expresiones cron ni reglas de zona horaria. Las definiciones nuevas empiezan activadas. Pausar o eliminar afecta a las ocurrencias futuras, no al trabajo ya asignado, en ejecución o en cola. Las ocurrencias perdidas y los envíos fallidos no se reintentan. Las definiciones persisten; las entradas en cola no.

La salida JSON es un objeto en stdout, con diagnósticos en stderr. List devuelve `{revision, prompts}`; show/create/update/enable/disable devuelven `{revision, scheduledPrompt}`; delete devuelve `{revision, id, deleted:true}`. La salida en modo texto de list es una tabla; los registros detallados usan JSON incluso sin `--json`. Los registros de chat nuevo devueltos omiten `executorId` para Local; una definición de reemplazo debe seguir indicando `"executorId":"local"` explícitamente. History devuelve `{revision, retention:"controller-process", capacity:200, runLog}`, de más reciente a más antiguo. `--limit` tiene 50 por defecto y acepta de 1 a 200. El registro conserva solo los últimos 200 resultados de envío de todo el espacio de trabajo, que se borran al reiniciar el controlador. No es historial de finalización de agentes. Filtrar por un ID de programación eliminado es válido; las programaciones únicas desaparecen después de ejecutarse o de perderse.

Las mutaciones se envían una vez. Una respuesta perdida, mal formada o sobredimensionada, o una interrupción después del envío, pueden significar que la mutación se confirmó. Inspecciona las programaciones antes de reintentar; una revisión nueva no es una clave de deduplicación. Los códigos de salida son 0 para éxito confirmado, 2 para entrada de CLI no válida, 3 para fallo de dominio, transporte o conflicto o resultado desconocido, y 130 para interrupción.

La API existente devuelve una instantánea completa incluso para mutaciones. Los catálogos grandes pueden superar el límite de respuesta de 8 MiB de la puerta de enlace: las lecturas fallan y los resultados de las mutaciones pasan a ser desconocidos. Los límites de historial del lado del cliente no reducen la carga útil transmitida. No se ofrece ejecución inmediata, reordenación, archivos adjuntos, expansión de fragmentos ni historial persistente. `<garcon-schedule>` en banda sigue siendo una interfaz separada de creación en el chat actual sobre el mismo programador; la gestión de la CLI no añade un envoltorio de acción al texto del prompt. Las programaciones publicadas de flujos de trabajo aparecen en list y history, pero solo el navegador autenticado puede previsualizar, inscribir, actualizar o reactivar su consentimiento de ejecución. La creación de una programación para un flujo de trabajo guardado desde el cuadro de diálogo de Flujos de trabajo está aplazada. Los comandos create y update de la CLI no pueden escribir un destino de flujo de trabajo publicado. Las rutas exclusivas del navegador `POST /api/v1/scheduled-prompts/workflows/update-preview` y `PUT /api/v1/scheduled-prompts/workflows` mueven una programación a un guardado más reciente con vista previa y aprobación nuevas. Las entradas correctas del historial de programaciones de flujos de trabajo usan `started-workflow` y `workflowRunId`.

## Tickets {#tickets}

Los tickets pertenecen al espacio de trabajo seleccionado de Garcon, independientemente de los chats y de Git. Todos los comandos usan la API autenticada del servidor; la CLI nunca abre la base de datos de tickets ni inicia un agente.

```bash
garcon-cli ticket create --title 'Preserve failed-save drafts' --cwd /path/to/worktree
garcon-cli ticket create --title 'Release checklist' --project 'September release' --priority 1
garcon-cli ticket list --ready --json
garcon-cli ticket read G-42
garcon-cli ticket update G-42 --expected-revision 1 --patch '{"status":"in-review","labels":["ui"]}'
garcon-cli ticket claim G-42 --expected-revision 2 --from-chat 1000000000000001
garcon-cli ticket comment G-42 --stdin
garcon-cli ticket history G-42 --limit 20
garcon-cli ticket close G-42 --expected-revision 3 --resolution done --comment 'Verified through the API.'
```

`project` es una cadena arbitraria y editable, no una capacidad de directorio. Las creaciones nuevas resuelven un proyecto omitido a partir de `--cwd` o del directorio del proceso. Los worktrees normales de Git comparten la ruta del repositorio principal; los contextos que no son de Git usan su carpeta canónica. Si Git falla o no puede identificar el checkout principal, el valor predeterminado es el `--cwd` canónico o el directorio del proceso. Un `--project` explícito omite la búsqueda en el sistema de archivos. Las listas usan por defecto todos los proyectos y los tickets no cerrados, no el directorio del proceso. Usa `--include-closed` o un `--status closed` explícito para incluir el trabajo cerrado.

Las prioridades son `0` Urgente, `1` Alta, `2` Normal (predeterminada) y `3` Baja. Create acepta `--label` repetible, `--assignee chat:<id>|user:<ownerKey>|unassigned` y `--parent-id G-n`. La asignación a usuarios se limita a la clave de propietario inmutable de la cuenta autenticada actual, inicialmente su nombre de usuario original. Renombrar el inicio de sesión no cambia los selectores. Los propietarios estructurados usan `{ "kind": "user", "ownerKey": "original-name" }`; los nombres de usuario de los actores son etiquetas históricas. Update acepta un parche JSON que contiene title, description, project, un estado no cerrado, priority, labels, assignee o parentId; usa null de JSON para borrar assignee o parent. Solo `close` y `reopen` hacen transición hacia o desde Cerrado.

Lee la revisión actual antes de una mutación de campos o de flujo de trabajo. Añadir un comentario no necesita una revisión de ticket ni la avanza. Claim asigna atómicamente al llamador (o al chat declarado) y mueve Abierto a En curso; release quita solo la asignación de ese llamador. Ninguno de los dos es un bloqueo de control de acceso. `--from-chat` registra la procedencia declarada junto al principal HTTP real; no puede conceder permiso para editar un comentario escrito por un chat.

Los comandos de tickets de los agentes producen un aviso conciso en la transcripción por comando, con ID de ticket enlazables en el espacio de trabajo. Los avisos de relación nombran ambos tickets y el tipo de vínculo; los avisos de lista incluyen los filtros suministrados como valores literales. Cada aviso conserva su propia dirección de origen, incluso cuando un mensaje del asistente contiene varios comandos. Los sobres nativos `garcon-ticket-*-result` llevan JSON `{data, context?}` en caso de éxito o `{errorCode, message, context?}` en caso de fallo. El contexto opcional contiene solo filtros de lista o el tipo y destino de la relación, de modo que la recarga del historial nativo puede reconstruir los mismos avisos sin copiar descripciones de tickets ni cuerpos de comentarios.

Los comandos de tickets mal formados siguen visibles y no se ejecutan. Cuando los comandos de tickets de los agentes están activados, Garcon también intenta enviar, sin garantía de entrega, una respuesta `<garcon-command-rejected>` por cada mensaje afectado del asistente, con los fallos de borde detectados y orientación para corregirlos. Para cuerpos JSON, serializa primero el JSON y luego escapa una vez en XML `&`, `<` y `>`, dejando las etiquetas externas sin cambios. Reintenta solo los candidatos rechazados: otros comandos válidos del mismo mensaje pueden haberse ejecutado ya.

Los resultados de tickets y la retroalimentación de rechazo se ponen en cola como entrada de control oculta del servidor para un turno posterior, respetando las pausas de la cola. Nunca redirigen el turno activo: un proveedor puede confirmar una redirección tardía sin muestrearla. Ninguno crea un mensaje de usuario. La retroalimentación pendiente es efímera del proceso y se pierde al reiniciar el servidor; la recarga nativa reconstruye los avisos sin reproducir comandos ni retroalimentación.

Mutaciones adicionales:

```bash
garcon-cli ticket release G-42 --expected-revision 4
garcon-cli ticket reopen G-42 --expected-revision 5
garcon-cli ticket comment-edit G-42 --comment-id 33333333-3333-4333-8333-333333333333 --expected-revision 1 --body 'Updated progress.'
garcon-cli ticket comment-delete G-42 --comment-id 33333333-3333-4333-8333-333333333333 --expected-revision 2
garcon-cli ticket link G-42 --expected-revision 6 --target-id G-43 --target-revision 1 --link-kind blocks
garcon-cli ticket unlink G-42 --expected-revision 7 --target-id G-43 --target-revision 2 --link-kind blocks
```

`related` es una alternativa no dirigida a `blocks`. La agrupación por ticket principal no implica bloqueo. Los bloqueadores cancelados siguen sin resolver hasta que se desvinculan o se cierran más tarde como Completado. La edición o eliminación de comentarios es solo para el autor. La eliminación oculta el cuerpo actual del comentario pero conserva todas las versiones anteriores en el historial de actividad; no suprime el texto ya registrado.

Las lecturas están acotadas. Las listas aceptan filtros de proyecto, estado, prioridad, una etiqueta, responsable, listo y consulta literal de título y descripción. Los límites de list e history tienen 50 por defecto y un máximo de 100. Sigue las continuaciones devueltas con los mismos filtros:

```bash
garcon-cli ticket list --before-number 100 --expected-collection-revision 12
garcon-cli ticket read G-42 --include-description false --comment-limit 10 --before-comment-sequence 21 --expected-collection-revision 12
garcon-cli ticket history G-42 --before-sequence 300 --limit 20
```

Las continuaciones de list y de comentarios requieren la revisión de colección devuelta; actualiza desde la primera página si cambió. El historial de actividad inmutable no necesita un control de revisión. `--include-description false --comment-limit 0` lee solo metadatos y vínculos. Las respuestas nunca truncan en silencio los cuerpos escritos.

Cada mutación imprime su ID de solicitud generado, el ID de almacén esperado y el prefijo de comando de reintento resuelto en stderr **antes** del envío. Las creaciones también imprimen el proyecto resuelto. Si se pierde la confirmación, usa ese prefijo de conexión con la misma operación y el mismo cuerpo de ticket, sustituyendo o añadiendo `--request-id`, `--expected-store-id` y el `--project` inferido de creación impresos. El prefijo incluye la raíz de configuración y el rol de entorno de ejecución seleccionado, nunca `auto`. Sustituye las opciones de conexión antiguas en lugar de añadir duplicados. Reintentar a través de Local en lugar del ejecutor original es una autoridad diferente y no deduplica. El servidor devuelve el resultado confirmado original, incluso después de ediciones posteriores o de un reinicio. Ese resultado confirma la operación; usa `read` para el estado actual. Una carga útil cambiada con la misma identidad entra en conflicto. Una base de datos de tickets de reemplazo tiene un ID de almacén diferente y rechaza solicitudes obsoletas. La CLI nunca reenvía mutaciones automáticamente ni almacena la entrada estándar para recuperación.

`--stdin` suministra descripciones de creación, cuerpos de comentarios o comentarios de cierre como UTF-8 estricto de hasta 48 KiB; es mutuamente excluyente con la opción en línea correspondiente. Las solicitudes codificadas deben caber en 64 KiB, por lo que el texto con muchos escapes puede requerir un cuerpo más pequeño. `--json` emite solo la respuesta tipada en stdout; las pistas de progreso y reintento permanecen en stderr. La salida en modo texto muestra visiblemente las secuencias de control del terminal; JSON sigue sin pérdidas mientras escapa los controles del terminal. La salida 0 significa éxito confirmado, 2 significa entrada de CLI no válida y 3 significa un fallo de dominio o transporte. Un comando interrumpido sale con 130 y puede haberse confirmado ya.

## Navegador {#browser}

`garcon-cli browser` controla las pestañas del navegador propiedad del ejecutor descritas en [Pestañas del navegador en ejecutores](./executor/browser.md). Así usan los agentes un navegador: cualquier proveedor con una herramienta de shell puede llamarlo y leer el resultado dentro de su turno. Cada comando funciona a través del HTTP directo del controlador y de una puerta de enlace de ejecutor autorizada con acceso normal de CLI al espacio de trabajo.

```bash
garcon-cli browser open http://localhost:5173 --json
garcon-cli browser tabs
garcon-cli browser snapshot <tab-id>
garcon-cli browser click <tab-id> e12
garcon-cli browser type <tab-id> e7 'synthetic@example.com' --submit
garcon-cli browser wait <tab-id> --text 'Signed in' --timeout-ms 15000
garcon-cli browser screenshot <tab-id> --output page.png
garcon-cli browser release <tab-id>
```

| Comando | Efecto |
| --- | --- |
| `tabs` | Lista los ID de pestaña, los titulares y los ID de cualquier diálogo visible. |
| `open [<url>]` | Abre una pestaña retenida por el agente e imprime su ID de pestaña. Los hosts sin esquema usan `http` para loopback, direcciones IP y puertos explícitos, y `https` en caso contrario. |
| `close <tab-id>` | Cierra una pestaña; cerrar una pestaña que ya no existe tiene éxito. |
| `navigate <tab-id> <url>`, `back`, `forward`, `reload` | Navega la pestaña. |
| `snapshot <tab-id>` | Imprime el árbol de accesibilidad como líneas con sangría, como `- button "Sign in" [ref=e12]`. |
| `click <tab-id> <ref> [--button left\|middle\|right] [--double]` | Hace clic en el centro del elemento. |
| `hover <tab-id> <ref>` | Mueve el puntero sobre el elemento. |
| `type <tab-id> <ref> <text\|-> [--submit]` | Reemplaza el valor del campo; `--submit` pulsa Enter después. |
| `press <tab-id> <key>` | Pulsa una tecla como `Enter`, `Tab` o `Control+A`. |
| `select <tab-id> <ref> <value>...` | Selecciona opciones por valor o etiqueta visible. Un selector de opción única toma exactamente un valor. |
| `scroll <tab-id> [--ref <ref>] [--dx <px>] [--dy <px>]` | Una referencia por sí sola lleva el elemento a la vista. Los deltas desplazan en el elemento o en el centro de la ventana gráfica y vuelven cuando el desplazamiento se detiene. |
| `upload <tab-id> <ref> <path>...` | Configura hasta 32 archivos en una entrada de archivos. |
| `evaluate <tab-id> <expression\|->` | Evalúa JavaScript en la página e imprime el resultado JSON. `undefined` se imprime como `undefined` y tiene un `valueJson` nulo con `--json`; las funciones, los símbolos y `NaN` se imprimen como una cadena JSON de su descripción. |
| `wait <tab-id> [--text <text>] [--url <fragment>] [--timeout-ms <ms>]` | Espera el texto de la página o un fragmento de URL, sondeando cada 250 ms durante 1 a 30 000 ms (10 000 por defecto). |
| `screenshot <tab-id> --output <file.png> [--force]` | Escribe un PNG de la ventana gráfica, sea cual sea la extensión del archivo. |
| `dialog <tab-id> accept\|dismiss --dialog-id <id> [--text <prompt-text>]` | Responde al diálogo JavaScript abierto de la pestaña. `accept` sin `--text` envía el texto predeterminado de un prompt; `--text` se aplica solo a los diálogos `prompt()`. |
| `release <tab-id>` | Libera la retención del agente para que una persona u otro agente pueda usar la pestaña. |

Cada comando acepta `--executor local|<uuid>`. Sin él, los comandos usan el ejecutor predeterminado del contexto de la CLI: Local a través del controlador, o el ejecutor de origen a través de su puerta de enlace, nunca Local como alternativa. Las pestañas y sus ID pertenecen a ese ejecutor; una pestaña en otro ejecutor necesita el mismo `--executor` explícito en cada comando.

La CLI siempre actúa como un agente, incluso cuando una persona la ejecuta en un terminal. El controlador adjunta la política de sitios de agentes configurada en los ajustes de Garcon, y el ejecutor la aplica contra el origen actual de la página antes de la navegación y de cada acción. Los agentes solo pueden abrir URL `http`, `https` y `about:blank`, y la política decide el acceso, las descargas y las subidas por sitio; por defecto permite el acceso y las descargas y deniega las subidas. La política no es accesible a través de la CLI.

Una pestaña está retenida por una persona, un agente o nadie. Las pestañas que abre un agente empiezan retenidas por el agente. Mientras una persona retiene una pestaña, las acciones del agente fallan con `BROWSER_USER_IN_CONTROL`; abre otra pestaña o pide a la persona que deje continuar al agente. `release` devuelve una pestaña. Las pestañas retenidas por agentes que nadie observa se cierran después de 30 minutos sin una solicitud del agente.

Las referencias provienen de la última instantánea de la pestaña. Una instantánea más reciente o una navegación del marco principal las borra, y una referencia borrada falla con `BROWSER_STALE_REF`: toma una instantánea nueva y usa sus referencias. Las instantáneas están limitadas a 20 000 caracteres y los resultados de evaluación a 64 KiB; el truncamiento se informa en stderr. Mientras un diálogo JavaScript está abierto, las acciones de la página fallan hasta que `dialog` lo responda. Ningún comando espera a que aparezca un diálogo; sondea `tabs --json` y lee el `dialogId` de la pestaña. Pasa ese valor exacto a `dialog --dialog-id`; un ID de un diálogo anterior no puede responder a un reemplazo. Un ID nulo significa que el agente no ve ningún diálogo. El controlador lo oculta cuando una persona retiene la pestaña o el ejecutor no puede confirmar el acceso tanto al documento actual como al origen del diálogo. Una página `about:blank` permitida aún puede tener un ID visible.

Un ejecutor retiene como máximo ocho pestañas del navegador, y las ventanas emergentes cuentan para ese límite. Una ventana emergente que una página abre por encima de ese límite se cierra de inmediato, aunque `window.open` de la página siga devolviendo un objeto de ventana; cierra una pestaña y repite la acción si falta una ventana emergente.

El controlador limita cada registro de pestaña de la CLI, incluido `release`, a `tabId`, `holder` y `dialogId`. Omite las URL, los títulos, el contenido de los diálogos y las descargas independientemente del acceso al sitio. La salida simple muestra esos ID y el titular; `snapshot` y `evaluate` añaden su resultado. `--json` imprime en su lugar la respuesta tipada del controlador. El JSON de screenshot informa de la ruta escrita, el tamaño y el número de bytes, no de la imagen. Escribe los deltas de desplazamiento negativos como `--dy=-600`.

`type -` y `evaluate -` leen como máximo 64 KiB de UTF-8 desde la entrada estándar donde se ejecuta la CLI; se quita un salto de línea final del texto escrito. Las rutas de subida nombran archivos en el ejecutor de la pestaña. Cuando la pestaña está en el propio ejecutor de la CLI, las rutas relativas se resuelven contra el directorio actual; para otro ejecutor deben ser absolutas y se envían sin cambios. `screenshot --output` escribe un archivo PNG privado donde se ejecuta la CLI, de forma atómica, rechaza una ruta existente a menos que se suministre `--force`, y siempre rechaza un directorio. Una escritura fallida informa del motivo del sistema operativo, como un directorio principal ausente.

Las acciones se envían una vez y nunca se reintentan automáticamente. Un tiempo de espera agotado, una respuesta perdida, una interrupción o un error del servidor después del envío pueden significar que la acción se ejecutó; la CLI lo indica y deja la pestaña tal como está. `BROWSER_ACTION_PARTIAL` (HTTP 422) también significa que la página puede haber cambiado, por ejemplo si la escritura tuvo éxito pero el envío falló. Inspecciona la pestaña con `snapshot` antes de reintentar. Los rechazos confirmados, como una referencia obsoleta o una persona con el control, conservan su error original. Los códigos de salida siguen la tabla de [Entrega asíncrona y redirección](#asynchronous-delivery-and-steering): `2` para entrada no válida, `3` para resultados del navegador, de transporte y desconocidos, y `130` para interrupción.

## Iniciar y reanudar {#start-and-resume}

Los metadatos en modo texto, las visualizaciones de transcripciones y los diagnósticos muestran visiblemente los caracteres de control del terminal. JSON y los documentos exportados siguen sin pérdidas. Las respuestas finales del asistente escapan los controles cuando stdout es un terminal; las respuestas finales canalizadas conservan el texto original.

Inicia un chat visible y espera su turno aceptado:

```bash
garcon-cli \
  --runtime controller \
  start \
  --cwd /path/to/project \
  --agent codex \
  --model gpt-5.4 \
  --permissions acceptEdits \
  --reasoning-effort high \
  --title "Implement validation" \
  --tag implement \
  "Implement the validation and run its focused tests."
```

En texto simple, start y resume imprimen el identificador aceptado antes de esperar.

```text
chat id: 1785337200123456
turn id: 7fc16cb7-53e0-4c10-a4a4-cd85900eb548
```

Reanuda la misma sesión del agente sin repetir su selección guardada:

```bash
garcon-cli --runtime controller resume 1785337200123456 \
  "Address the review findings."
```

Inicia un chat sin esperar a que su turno termine:

```bash
garcon-cli --runtime controller start-async \
  --cwd /path/to/project \
  --agent codex \
  --model gpt-5.4 \
  "Investigate the failing release check."
```

`start-async` imprime los ID de chat y de turno aceptados y luego vuelve. `--json` emite un sobre versionado que contiene el recibo exacto, el chat principal de delegación, el linaje, la instancia del servidor, el espacio de trabajo y el resultado de la actualización del título. Usa el ID de turno con `wait` cuando importe la identidad exacta de finalización.

`start --json` y `resume --json` síncronos almacenan en búfer un documento versionado hasta que el turno termina. Reutilizan los campos de aceptación asíncronos correspondientes y añaden `turnReceipt`; `resume` también informa de su resultado de actualización del título. Los recibos fallidos, interrumpidos y con salida no disponible se imprimen igualmente antes de que la CLI devuelva el mismo estado de salida distinto de cero que la salida simple.

Si el sondeo falla después de la aceptación en el mismo controlador, las variantes síncronas de `start`, `resume` y `fork` con prompt informan de los `chatId` y `turnId` aceptados en stderr. La salida estándar de JSON permanece vacía. Las interrupciones y los reinicios del controlador tienen diagnósticos separados. La ejecución puede continuar. Inspecciona ese turno exacto en Garcon o usa `wait <chat-id> --turn <turn-id> --json` con acceso al recibo antes de volver a enviar.

Para obtener un identificador inmediato, usa `start-async --json` o `resume-async --json` y luego `wait --json`. Comprueba primero las [reglas de permisos de reanudación](#asynchronous-delivery-and-steering). Cambiar a la reanudación asíncrona puede habilitar el modo heredado que omite permisos.

Los chats nuevos creados a través de la CLI reciben la etiqueta `cli`. Añade etiquetas repetibles con `--tag review --tag delegated`. `--title` establece el título del chat.

Las escrituras nuevas de títulos de chat están limitadas a 4 KiB de UTF-8 después de recortar espacios, incluidos los cambios de nombre y `--title`. Los títulos almacenados sobredimensionados existentes se conservan hasta un cambio de nombre acotado explícito; aún pueden causar lecturas sobredimensionadas de la puerta de enlace hasta que se reparen. Los títulos derivados de bifurcaciones reservan espacio para su sufijo numérico. Los títulos generados conservan su límite más estricto de 120 caracteres.

Usa `--parent <chat-id>` cuando el chat nuevo se delega desde un chat existente, por ejemplo cuando un agente inicia otro para una revisión. Garcon registra un chat principal de delegación en `parentChatId` y anida el chat hijo en la barra lateral. El chat principal debe existir en el mismo espacio de trabajo. Declararlo no copia el contenido de la transcripción, no hereda ajustes de ejecución ni hace que ninguno de los dos chats espere al otro. `--parent` es solo para la creación y no se puede usar con `resume`. Usa `set-parent` para editar la delegación más tarde.

`garcon-cli list prompts` y `garcon-cli list scripts` marcan una entrada como `unavailable` cuando el controlador informa de un error de texto o de script. Las listas no incluyen los textos ni el código Python, tampoco con `--json`. Repara el archivo o guarda un reemplazo antes de seleccionarlo en un chat nuevo.

Para `start` y `start-async`, omite `--preamble` y `--no-preamble` para que el servidor seleccione las entradas automáticas según el proyecto, el agente y las etiquetas del chat nuevo. Los chats delegados no heredan las etiquetas ni la selección del chat principal.

Usa `--no-preamble` para una selección vacía explícita. Como alternativa, repite `--preamble <alias|uuid>` para texto o el grupo de scripts predeterminado, o `--preamble <alias|uuid>:<group>` para un grupo de scripts con nombre. Por ejemplo, `--preamble 11111111-1111-4111-8111-111111111111:member` selecciona el grupo `member` del archivo instalado. El orden importa. Selecciona cada entrada una sola vez, por alias o por UUID v4 en minúsculas. Los nombres de grupo coinciden con `[a-z][a-z0-9_]{0,63}`. Omite el sufijo para el grupo predeterminado porque `:default` no es válido. Resume conserva la selección existente del chat.

`garcon-cli show <alias|uuid>` muestra el prompt o script guardado. Para los prompts, usa `--expand` con los argumentos predeterminados o `--arguments <text>` con los tuyos. Indica el contexto con `--chat <id>` o `--cwd <path>`. Los scripts no admiten estas opciones.

```bash
garcon-cli \
  --runtime controller \
  start \
  --cwd /path/to/project \
  --parent 1785337200123456 \
  --agent claude \
  --model claude-sonnet-4-5 \
  --tag review \
  "Review the parent chat's implementation."
```

La CLI admite delegación con capacidad de escritura y no fuerza el modo de plan. Los valores de permisos y razonamiento usan el catálogo en vivo del agente seleccionado. Un prompt `-` único lee UTF-8 de la entrada estándar. Usa `--` antes de un texto de prompt que empiece con un token similar a una opción. Los prompts que empiezan con palabras de comando no son ambiguos después de `start`, `start-async` o `resume`.

Para tareas largas, selecciona **Persistente** en el menú de nivel de razonamiento de Codex o usa `--agent codex --model gpt-6.3-astra --reasoning-effort persistent`. Esto da a Codex más tiempo para un turno y puede usar más tokens. No programa turnos nuevos ni reinicia trabajo interrumpido. Elige **Predeterminado** (`--reasoning-effort none`) u otro nivel de razonamiento antes de cambiar un chat existente a un modelo diferente.

Para `start`, `start-async` y `resume` que hace un traspaso a otro agente, omitir `--reasoning-effort` conserva el nivel de razonamiento guardado si es compatible con el modelo seleccionado. Un nivel de razonamiento Persistente guardado vuelve a `none` en modelos distintos de GPT-6.3-Astra. Un nivel de razonamiento incompatible solicitado explícitamente se rechaza, no se sustituye.

Interrumpir el terminal desvincula la CLI sin detener el trabajo en Garcon.

## Bifurcar chats {#fork-chats}

Crea una bifurcación de todo el chat en la marca de agua actual de la transcripción del chat de origen:

```bash
garcon-cli --runtime controller fork 1785337200123456
```

Añade un prompt para crear la bifurcación e iniciar su primer turno de forma atómica. Es una operación del servidor, no una bifurcación seguida de una reanudación admitida por separado:

```bash
garcon-cli --runtime controller fork 1785337200123456 \
  "Continue the investigation in a separate chat."

garcon-cli --runtime controller fork-async 1785337200123456 \
  --json "Run the independent review."
```

`fork` sin prompt vuelve después de la creación. `fork` con prompt espera al turno nuevo, mientras que `fork-async` devuelve de inmediato las identidades aceptadas de la bifurcación y del turno. Un mensaje `-` único lee la entrada estándar. Todas las formas aceptan `--json`; el JSON síncrono con prompt añade `turnReceipt` a los mismos campos de aceptación emitidos por `fork-async`.

Por defecto, si el proveedor no puede completar la bifurcación nativa, Garcon rechaza la operación. Pasa `--allow-handoff-fork` solo cuando una bifurcación congelada del registro de Garcon sea una alternativa aceptable. La alternativa conserva la transcripción neutral respecto al proveedor pero inicia una sesión nativa nueva. La bifurcación en un mensaje no se expone en este comando de la CLI.

`fork` y `fork-async` con prompt heredan los ajustes de ejecución guardados del chat de origen, incluido su modo de permisos, tanto en entornos de ejecución del controlador como del ejecutor. `--allow-handoff-fork` autoriza solo la alternativa de historial.

Las bifurcaciones con prompt usan el registro de comandos y reintentan de forma segura una solicitud correlacionada idéntica después de un fallo de transporte ambiguo. Las bifurcaciones sin prompt se envían sin identidad de solicitud, por lo que no se reintentan automáticamente; un fallo ambiguo indica el ID de chat de destino generado que debes inspeccionar primero.

## Descubrir selecciones exactas {#discover-exact-selections}

Para los [chats de comandos de Shell](./shell.md), `list models --agent shell` lista las variantes de ejecución de shell y `--model sh|bash|zsh|fish` selecciona una. No se necesita ninguna selección de proveedor, endpoint, permisos ni razonamiento. Start y resume conservan el código fuente literal y devuelven stdout inerte, incluido un resultado vacío de éxito silencioso.

Las entradas del catálogo de agentes y `list agents --json` siempre incluyen `executionPolicy` (`conversation` o `literal`) y `selectionLabel`. `list models --json` también incluye esa etiqueta; la lista simple la usa como encabezado de la columna de selección. Los metadatos de ejecución incompletos se rechazan en lugar de suponer que son conversacionales.

Consulta el servidor en ejecución en lugar de adivinar valores de proveedor, modelo, permisos o nivel de razonamiento:

```bash
garcon-cli list agents
garcon-cli list providers --agent codex
garcon-cli list endpoints --provider local-openai --agent codex
garcon-cli list models --agent codex --provider local-openai
garcon-cli list permissions --agent codex
garcon-cli list reasoning-efforts --agent codex
```

Los comandos de lista imprimen tablas compactas y aceptan `--json` para scripts y agentes.

`--provider` acepta un ID de proveedor configurado o su nombre visible exacto, sensible a mayúsculas. Entrecomilla los nombres que contienen espacios. Los ID tienen prioridad sobre los nombres. Si varios proveedores tienen el mismo nombre, usa un ID; los filtros de agente, modelo y endpoint no desambiguan los nombres de proveedores. Esto se aplica a las listas de catálogo, los inicios y las sobrescrituras de modelo en resume. El enrutamiento resuelto y la configuración guardada de los chats siempre usan ID canónicos. Renombrar un proveedor cambia el nombre que los comandos futuros pueden seleccionar, sin cambiar los chats existentes.

## Buscar por sesión nativa {#lookup-by-native-session}

Resuelve la vinculación actual de la sesión nativa de un agente a través del servidor autenticado:

```bash
garcon-cli lookup-native-session session-123
garcon-cli lookup-native-session session-123 --agent codex
```

Se consultan las vinculaciones actuales del ejecutor seleccionado. El filtro opcional `--agent` usa un ID de agente exacto. Si el controlador conoce los agentes instalados de ese ejecutor, un ID fuera de ese inventario se rechaza como no compatible. Sin un inventario, el filtro sigue aplicándose a las vinculaciones almacenadas. El ejecutor no tiene que estar en línea. Exactamente una coincidencia imprime solo el ID de chat de Garcon de 16 dígitos y un salto de línea. Ninguna coincidencia o varias coincidencias fallan sin escribir en stdout. No se buscan vinculaciones históricas, reemplazadas, traspasadas, borradas ni eliminadas.

## Presentación de mensajes {#message-presentation}

Los mensajes de start, resume y `resume-async` pueden añadir un encabezado visual con `--message-title` y `--message-style info|notice|error|custom`. Un título por sí solo usa `notice`. El estilo personalizado usa `--color <light[,dark]>`.

La presentación distingue el mensaje de usuario normal en Garcon y no se incluye en el prompt enviado al agente. `--collapsible` inicia el cuerpo del mensaje contraído.

```bash
garcon-cli --runtime controller resume 1785337200123456 \
  --message-title "Deployment constraint" \
  --color 0ea5e9,7dd3fc \
  --collapsible \
  "Do not deploy until the migration checksum matches."
```

El reinicio, la reproducción, los enlaces compartidos y las bifurcaciones congeladas conservan la presentación de la CLI. La recarga explícita del historial nativo y los segmentos de bifurcación nativos del proveedor pueden descartarla.

## Búsqueda e historial de chats {#search-and-chat-history}

Lista una página acotada de metadatos de chat, opcionalmente usando los operadores de filtro de chats de la barra lateral. El controlador filtra y pagina el catálogo. Después de la detección de endpoints, cada comando `chats`, `search` o `read` emite una solicitud tipada en cualquiera de los receptores de la CLI. El cliente no obtiene de antemano el catálogo de chats ni pagina a través de la transcripción.

Los resúmenes de chat y de búsqueda incluyen un `executorId` explícito (`local` para las vinculaciones Local heredadas). Las listas en modo texto, los resultados de búsqueda y el estado muestran el ejecutor por separado de la ruta del proyecto, ya que rutas idénticas pueden referirse a hosts diferentes.

```bash
garcon-cli --runtime controller chats --json
garcon-cli --runtime controller chats \
  --filter 'project:/garcon tag:cli is:!archived' \
  --limit 50 --offset 0
```

Los operadores de metadatos admitidos son `title:`, `tag:`, `agent:`, `model:`, `project:`, `id:` exacto, delegación directa `parent:`, linaje directo `source:`, `created-before:`, `created-after:`, `updated-before:`, `updated-after:`, `status:active|unread` e `is:pinned|normal|archived`. Niega un grupo de orden con `is:!pinned`, `is:!normal` o `is:!archived`. Los valores de identidad separados por barras verticales son alternativas OR dentro de una cláusula, y las cláusulas de identidad repetidas se combinan con AND. Los grupos de título y etiqueta repetidos también se combinan con AND; los valores de agente, modelo y proyecto se acumulan como alternativas. Los términos simples se combinan con AND y coinciden con el título del chat, la ruta del proyecto y las etiquetas; las vistas previas primera y última cuentan solo cuando el llamador también tiene acceso a la transcripción. Sin ese acceso, la proyección de metadatos también omite los títulos derivados del primer mensaje. `chats` ordena por actividad efectiva descendente y usa el ID de chat como desempate estable. El operador `workflow:` de la barra lateral filtra ejecuciones de flujos de trabajo en el navegador, y `chats --filter` lo lee como un término simple.

`parent:<chat-id>` lista los chats hijos delegados directos; `source:<chat-id>` lista bifurcaciones y continuaciones por traspaso creadas desde ese origen. Ninguno sigue a los ancestros. Un chat puede coincidir con ambos con ID diferentes. Los resúmenes JSON exponen `parentChatId` y `lineage` inmutable de forma independiente, no `parentRelation`.

Los valores de filtro de solo fecha significan `00:00:00.000Z`. Las fechas y horas deben ser RFC3339 con una `Z` explícita o un desplazamiento numérico y una precisión máxima de milisegundos. Las comparaciones antes y después son estrictas. `created-*` usa la hora de creación del chat; `updated-*` usa la última actividad de transcripción o lista. Los cambios de nombre, etiqueta, fijado y archivo no avanzan ese campo de actividad.

Busca en el contenido normalizado de las transcripciones y une cada resultado con los metadatos del chat:

```bash
garcon-cli --runtime controller transcript-search enable
garcon-cli --runtime controller transcript-search rebuild --json
garcon-cli --runtime controller transcript-search status --json
garcon-cli --runtime controller search '"version bump"' \
  --filter 'project:/garcon agent:codex' \
  --sort relevance --limit 20 --offset 0 --snippets 20 --role user --json
```

`--snippets` acepta de 1 a 20 resultados por chat (3 por defecto). `--role` selecciona `user`, `assistant`, `tool` o `system` antes de muestrear los mensajes coincidentes. Las bases de datos de búsqueda nuevas incluyen el índice de autores de cobertura desde su creación. Una base de datos existente sin él se abre normalmente y el filtrado de autores usa la alternativa de coincidencia individual hasta que se reconstruye el índice derivado; no se crea ningún índice en segundo plano que retrase las nuevas escrituras. La alternativa informa de resultsTruncated después de 12 000 candidatos por término. Las versiones anteriores que requieren el esquema previo descartan automáticamente la base de datos de búsqueda derivada y reindexan las transcripciones al volver a una versión anterior.

La búsqueda en transcripciones está desactivada por defecto y se activa o desactiva explícitamente con `transcript-search enable|disable`. Mientras la búsqueda está activada, `transcript-search rebuild` elimina y vuelve a crear el índice derivado y luego inicia una resincronización completa. `transcript-search status` informa de la fase del índice, la cobertura de chats, el trabajo de indexación en cola y activo, el trabajo pendiente y el progreso de la resincronización, el último código de error y las estadísticas de latencia de admisión, ejecución y total de consultas. El estado JSON es el documento de estado validado del servidor.

La búsqueda es léxica para palabras normales. Las frases de palabras entre comillas requieren palabras adyacentes en una misma entrada indexada. Los términos que contienen puntuación, como `#731`, `ABC-123`, `file_name` o `/workspace/src/index.ts`, coinciden en cambio con su grafía literal, sin distinguir mayúsculas, conservando la puntuación y sin expansión de prefijos de palabra. Los bordes de palabras de identificadores son exactos: `#731` no coincide con `731` ni con `#7310`. Entrecomillar un identificador conserva el mismo comportamiento literal; las frases entrecomilladas con puntuación conservan también esa puntuación. El espacio en blanco se normaliza a espacios. La puntuación de la prosa también es significativa: `TypeError:` requiere los dos puntos, y los apóstrofos rectos y curvos son distintos. La grafía literal no pliega acentos ni formas Unicode compuestas o descompuestas. La coincidencia sin distinción de mayúsculas conserva el tokenizador Unicode y los límites de plegado de mayúsculas existentes del índice; algunos pares de mayúsculas Unicode más nuevos no son equivalentes en el índice. Su tokenizador también trata algunos símbolos más nuevos y glifos de uso privado como caracteres de palabra. Un identificador seguido directamente de uno de esos caracteres puede no encontrarse por sí solo, incluso cuando ese carácter parece puntuación o un emoji. Las consultas literales conservan candidatos FTS exactos en lugar de candidatos de prefijo amplios. No hay sintaxis de comodines: `*` es puntuación literal. Las coincidencias de prefijo se muestran como `prefix("word")`, no como sintaxis de consulta. Usa comillas dobles para frases que contienen apóstrofos; las comillas simples delimitan frases y no pueden encerrar un apóstrofo. El espacio en blanco fuera de las comillas separa términos, incluido el espacio en blanco Unicode. Una comilla de apertura directamente después de `:` permanece en el mismo término, como en `key:"value"`. Otras comillas dobles inician una frase separada, y una comilla de cierre termina su término: `class="banner"` y `"type":"tool_use"` se compilan por tanto en términos separados. Encierra un fragmento completo entre comillas simples, como `'class="banner"'` o `'"type":"tool_use"'`, para exigir su grafía literal dentro de una entrada. Los términos se combinan con AND en el ámbito del chat y pueden aparecer en mensajes diferentes; las palabras normales sin comillas de al menos tres puntos de código usan coincidencia de prefijo. El resultado simple muestra la consulta interpretada, etiqueta la actividad del chat por separado de las marcas de tiempo de los fragmentos e imprime un comando `read` de seguimiento exacto con el espacio de trabajo resuelto, el directorio de configuración, la aserción opcional del servidor y las inclusiones de categoría necesarias para conservar el ancla coincidente. Las marcas de tiempo de los fragmentos responden cuándo se escribió el mensaje coincidente; la ordenación por actividad no ordena las menciones por hora.

El filtrado de metadatos ocurre antes de la clasificación y restringe el conjunto de candidatos del servidor. Un filtro vacío busca todos los candidatos permitidos. Un filtro que selecciona más de 10 000 chats se rechaza en lugar de dividirse en búsquedas clasificadas de forma independiente.

Los resultados de búsqueda están paginados. Sigue solo `page.hasMore` y `page.nextOffset`; una matriz de resultados corta no demuestra que la paginación esté completa. Las páginas con desplazamiento no son una instantánea mientras los chats cambian, así que los llamadores deben deduplicar los ID de chat y comparar los totales entre páginas. `--sort created` es el orden menos volátil para enumeraciones largas.

Los diagnósticos de cobertura se escriben en stderr. Los chats pendientes, fallidos, sin indexar o no compatibles significan que el resultado no puede establecer ausencia. La cobertura fallida incluye hasta 20 detalles tipados de chat con el ID de chat afectado, la etapa de fallo, el código de error, la frontera indexada cuando está disponible y la clasificación de recuperación; se indica cuántos detalles se omitieron para conservar el total cuando existen más fallos. Del mismo modo, `resultsTruncated` tiene dos causas separadas: un límite de filas o el presupuesto compartido de escaneo de 3.5 segundos detuvo un término, o el plazo de 4.5 segundos terminó mientras se recopilaban los fragmentos. Un resultado ausente no demuestra nada y `page.total` es un límite inferior. Los fragmentos pueden faltar incluso cuando todos los términos terminaron. Cada chat devuelto sigue coincidiendo con todos los términos. Usa una palabra menos común o busca en chats individuales antes de sacar una conclusión negativa. La verificación literal usa la misma muestra acotada de candidatos FTS, así que las diferencias solo de puntuación no superan el límite de muestreo. Las entradas y resultados de herramientas se indexan con límites de tamaño, así que una coincidencia de ruta ausente no demuestra que la ruta nunca se usara. Si una vista de transcripción cambia después de seleccionar la página del índice, la respuesta informa de cuántos resultados obsoletos se quitaron. La CLI advierte para cualquier recuento positivo, incluida una página retenida parcialmente, y los llamadores deben volver a ejecutar la búsqueda. `page.hasMore` y `page.nextOffset` siguen siendo la autoridad. La búsqueda desactivada sale con la orientación exacta del comando de activación. Los estados de índice ocupado, tiempo de espera agotado y no disponible siguen siendo fallos operativos reintentables. Las consultas de búsqueda no válidas salen como fallos de argumentos.

Lee contexto acotado alrededor de un ordinal de búsqueda mientras fijas la vista de la transcripción:

```bash
garcon-cli --runtime controller read 1785337200123456 84 \
  -B 5 -A 5 --transcript-view-id view-1

garcon-cli --runtime controller read 1785337200123456 84 \
  --before-context 3 --after-context 8 --include tools --json
```

`-B` y `-A` cuentan las entradas mostradas después del filtrado. Por defecto, `read` conserva la estructura principal de la conversación: mensajes de usuario y de asistente, actualizaciones de progreso del asistente, resúmenes de compactación y avisos de cuarentena del historial heredado. Una actualización de progreso del asistente (`assistant-progress`) es una nota condensada que el asistente escribió al usuario durante un turno. El proveedor la devolvió en forma abreviada, así que no la cites como texto literal ni como comando. Las categorías opcionales de `--include` se pueden repetir o separar con comas:

- `tool-calls`
- `tool-results`
- `reasoning`
- `permissions`
- `diagnostics`
- `handoffs`
- `tools`, abreviatura de ambas categorías de herramientas

Las entradas de herramientas se incluyen de forma opcional porque pueden consumir toda una ventana de contexto acotada, pero a menudo son la evidencia decisiva de comandos, rutas de archivos y fallos. Si el ancla misma queda excluida, `read` falla e indica la categoría requerida. Un ID de vista de transcripción suministrado evita que una transcripción cambiada o bifurcada devuelva contexto no correspondido; vuelve a ejecutar la búsqueda cuando la vista esté obsoleta.

Las solicitudes de Garcon Script son entradas `tool-calls`, y los resultados de scripts y las actualizaciones de chats hijos o de observación son entradas `tool-results`. Un ancla excluida indica la categoría requerida, como `--include tool-calls` o `--include tool-results`. `tools` incluye ambas. Las lecturas de la CLI ocultan el código fuente del script y omiten el ID del ejecutor de origen. El comando es de solo lectura y nunca ejecuta código de script almacenado.

La salida simple de read oculta las URL de datos y trunca cada entrada representada a 4000 caracteres. `read --json` conserva los valores normalizados completos en la ventana acotada y puede exponer entradas o resultados sensibles de herramientas cuando se incluyen esas categorías. El ancla exacta es obligatoria; cuando el contexto circundante alcanza el límite de bytes o de escaneo del servidor, stderr informa del truncamiento. Usa `export` para la transcripción de archivo completa.

## Esperar y consultar el estado {#wait-and-status}

Vuelve a vincularte a un turno aceptado sin enviar su prompt de nuevo:

```bash
garcon-cli --runtime controller wait 1785337200123456 \
  --turn 7fc16cb7-53e0-4c10-a4a4-cd85900eb548
```

`wait --json` imprime un recibo terminal de turno. La salida disponible contiene un valor `text`: la respuesta final completa del asistente seleccionada por la integración, incluidas todas sus partes de texto, sin comentarios anteriores. Las variantes síncronas de `start`, `resume` y `fork` con prompt, así como `wait` en texto simple, usan ese mismo resultado. Un final explícitamente vacío tiene éxito sin texto de respuesta; un turno correcto sin un final identificable informa de `no-final-response` y sale con un código distinto de cero. Los turnos fallidos e interrumpidos nunca devuelven comentarios parciales como respuesta. Los recibos pertenecen al proceso del servidor en ejecución y pueden caducar después de un reinicio o de la expulsión por retención, aunque la transcripción persistente siga disponible.

Inspecciona el progreso actual a nivel de chat cuando no hay disponible un identificador de turno retenido:

```bash
garcon-cli --runtime controller status 1785337200123456
garcon-cli --runtime controller status 1785337200123456 \
  --messages 20 --json
```

`status` informa del procesamiento, los controles de ejecución, las entradas pendientes, las solicitudes de permisos pendientes y 10 mensajes recientes normalizados de la transcripción por defecto. Las filas de permisos simples incluyen las protecciones exactas de ocurrencia, ejecución e instancia del servidor, además de comandos de permitir y denegar seguros para el shell cuando la solicitud admite una decisión booleana. Las filas estructuradas incluyen plantillas de respuesta tipadas para selecciones de opciones o texto libre, según lo admitan sus preguntas, en lugar de un comando de permitir. Siguen visibles con `--messages 0` o con una transcripción no disponible. `--messages` acepta de 0 a 200; cero omite la carga de la transcripción. JSON es la interfaz estable legible por máquina; el texto simple oculta los cuerpos de las imágenes y trunca los mensajes largos.

Cuando el proveedor suministra una explicación, status incluye `permission reason:`; la tarjeta de permiso del navegador y la transcripción también la conservan. Para Claude Code, Garcon aprueba automáticamente las solicitudes de herramientas individuales tanto en `bypassPermissions` como en `manualBypass`. `AskUserQuestion` sigue siendo interactivo en ambos modos.

Status es una observación única y no transaccional. Usa `wait` con los ID exactos del chat y del turno aceptados cuando importe la identidad de finalización.

Envía una decisión de permiso pendiente exacta usando todas las protecciones mostradas por status:

```bash
garcon-cli --runtime controller permission-decision 1785337200123456 \
  permission-occurrence-id allow \
  --run run-id --server-instance server-instance-id --json
```

Responde a una pregunta estructurada con los ID exactos mostrados por `status`:

```bash
garcon-cli --runtime controller permission-answer 1785337200123456 \
  permission-occurrence-id \
  --answers '[{"questionId":"question-id","selectedOptionIds":["option-id"]}]' \
  --run run-id --server-instance server-instance-id --json
```

`--answers` es una matriz JSON con una fila por cada pregunta respondida. Cada fila tiene un `questionId` único y una matriz `selectedOptionIds` que contiene ID de opción únicos. Usa `permission-decision ... deny` para omitir o rechazar la solicitud. Para una pregunta sin opciones ni texto libre, usa `selectedOptionIds: []`. `permission-decision ... allow` simple no es una respuesta a una pregunta: devuelve un error de validación (salida 2) y deja la pregunta pendiente para `permission-answer`.

Las preguntas con `allowFreeText: true` también aceptan una respuesta como `{"questionId":"QUESTION_ID","selectedOptionIds":[],"text":"Custom answer"}`. El texto reemplaza las selecciones de opciones a menos que la pregunta también tenga `allowNotes: true`. De forma independiente, las preguntas con `allowNotes: true` aceptan opciones seleccionadas con una nota, por ejemplo `{"questionId":"QUESTION_ID","selectedOptionIds":["OPTION_ID"],"text":"Only for tests"}`. El texto y las notas no deben estar en blanco y deben tener como máximo 16 KiB UTF-8 por respuesta. Omite `text` para una respuesta de opciones sin notas. Cada pregunta pendiente debe tener una respuesta. La misma carga útil funciona a través del controlador y de la puerta de enlace de CLI del ejecutor, sujeta al límite de tamaño total de solicitud de la puerta de enlace. El enmascaramiento de entrada secreta es solo de presentación: las respuestas enviadas siguen formando parte del historial de la conversación.

El comando nunca obtiene ni sustituye la solicitud más reciente. Su identidad de idempotencia determinista vincula la instancia del servidor, el chat, la ejecución y la ocurrencia, mientras que la carga útil completa también vincula la decisión. Repetir la misma decisión reproduce su resultado retenido; intentar la decisión opuesta entra en conflicto en lugar de responder a una solicitud más nueva. Tras un reinicio, Garcon rechaza las decisiones enviadas con los controles anteriores. La protección de reproducción y conflictos se aplica mientras el registro de comando acotado siga retenido. Después de un fallo ambiguo del proveedor y una expulsión posterior del registro, ya no se garantiza la protección de reintento; inspecciona el estado de permisos en vivo antes de otra decisión. El fallo de confirmación del proveedor se informa como resultado desconocido y no se reentrega automáticamente mientras ese registro siga retenido. Una decisión que el ejecutor nunca recibió, por ejemplo mientras se reconecta, se informa como no entregada y deja la solicitud pendiente; repetir el mismo comando una vez que el ejecutor esté listo la entrega.

## Metadatos de chat {#chat-metadata}

Los resúmenes de la API de lista de chats y de instantánea de chat incluyen `activityStatus` anulable: `working`, `complete`, `error` o `pending-user-action`. El controlador y la puerta de enlace de CLI del ejecutor devuelven el mismo estado; esto no cambia la sintaxis de la CLI.

Las instantáneas de chat pueden incluir el agente y el ejecutor propietarios de cada turno en cola. Estos propietarios de turnos futuros no cambian el propietario persistente actual usado por los comandos de la CLI.

Establece el ciclo de vida y los metadatos en valores deseados explícitos:

```bash
garcon-cli archive 1785337200123456
garcon-cli unarchive 1785337200123456
garcon-cli pin 1785337200123456
garcon-cli unpin 1785337200123456
garcon-cli rename 1785337200123456 "Review complete"
garcon-cli set-tags 1785337200123456 --tag review --tag complete
garcon-cli set-tags 1785337200123456 --clear
garcon-cli set-parent 1785337200123456 1785337200123457
garcon-cli set-parent 1785337200123456 --clear
```

Estos comandos son establecedores de estado deseado, no envoltorios de rutas de alternancia. Repetir uno converge sin reordenar ni emitir otro cambio. Fijar y archivar son grupos de orden mutuamente excluyentes. `set-tags` reemplaza el conjunto normalizado completo, incluida la etiqueta `cli`; `--clear` es el conjunto vacío explícito. Cada comando admite `--json` e informa de si cambió el estado autoritativo. Si se modifican los metadatos simultáneamente, prevalece la última escritura. Las confirmaciones de mutación perdidas o mal formadas y los errores ambiguos del servidor informan de un resultado desconocido, no de la prueba de que la solicitud nunca llegara. Inspecciona el valor actual antes de reintentar; las mutaciones de metadatos y de mantenimiento de búsqueda no se reintentan automáticamente. Las validaciones estructuradas y los rechazos previos al envío siguen siendo definitivos. La CLI reconcilia cualquier guardado de etiquetas incierto anterior con `GET chats/tags` y luego usa el conjunto deseado atómico `PUT chats/tags`. `PATCH chats/tags` del navegador conserva su línea base de comparación y asignación. Actualiza el controlador y los workers juntos para este cambio de API reenviada (revisión 12 del protocolo del ejecutor).

`set-parent` establece, reemplaza o borra un chat principal de delegación por ID de chat exacto. Las bifurcaciones y las continuaciones por traspaso se pueden asignar sin cambiar su ascendencia. Ambos chats pueden estar en ejecución, archivados o en ejecutores diferentes; que el ejecutor de destino esté listo es irrelevante. La autoasignación como chat principal y los ciclos de delegación se rechazan; el linaje no participa en esa comprobación. El agente del chat principal gana elegibilidad para futuros comandos delegados de reanudar, detener y quitar; el chat principal antiguo pierde esa elegibilidad. El trabajo ya admitido y su destinatario de resultado permanecen sin cambios. Establecer un chat principal no ejecuta trabajo, no copia contexto ni se suscribe a avisos de finalización. Las aplicaciones web abiertas actualizan el anidamiento y los filtros de chat principal automáticamente. El Mapa de chats muestra solo el linaje inmutable de bifurcación y traspaso, así que la asignación no cambia su topología.

Las bifurcaciones normales y las continuaciones de `/handoff` empiezan sin un chat principal de delegación. Los inicios de comandos de agente con `fork="true"` registran explícitamente tanto su chat principal de delegación como la marca de agua del origen copiada. El linaje por sí solo no concede controles delegados.

Al cambiar el chat principal desde el navegador o la CLI, prevalece la última escritura. Un guardado incierto puede haber cambiado ya la relación en vivo y la autoridad delegada. Inspecciona la lista antes de reintentar explícitamente; el siguiente `PUT chats/parent` reconcilia cualquier guardado no confirmado antes de aplicar su valor deseado. No hay reintento automático ni endpoint de recuperación separado. La eliminación de un chat principal sigue sin ser en cascada. La revisión 45 del protocolo del ejecutor separa la delegación y el linaje en las cargas útiles de chat reenviadas; actualiza el controlador, los workers, el navegador y la CLI juntos. Los sobres de automatización de la CLI usan el esquema 2. La migración 10 del espacio de trabajo convierte el esquema de registro 5 a 6 sin reescribir transcripciones. Los registros de delegación heredados conservan su chat principal pero no pueden recuperar el linaje de instantánea no registrado. La actualización es incompatible con binarios anteriores.

## Exportar {#export}

Exporta la transcripción completa en una marca de agua fijada del registro como Markdown o XML:

```bash
garcon-cli --runtime controller export 1785337200123456
garcon-cli --runtime controller export 1785337200123456 \
  --format xml --exclude tools --exclude reasoning \
  --output transcript.xml
```

Sin `--output`, stdout contiene solo el documento. La salida a archivo es privada y atómica; se rechaza una ruta existente a menos que se suministre `--force`.

Markdown está pensado para lectura humana y de agentes. XML usa elementos tipados explícitos y es el formato estructurado autoritativo. Ambos conservan ordinales persistentes para que las lagunas filtradas sigan visibles.

`--exclude` se puede repetir o separar con comas. Las categorías son:

- `tool-calls`
- `tool-results`
- `reasoning`
- `permissions`
- `diagnostics`
- `handoffs`
- `tools`, abreviatura de ambas categorías de herramientas

Los mensajes de usuario y de asistente, los resúmenes de compactación y las divulgaciones de cuarentena del historial heredado no se pueden excluir. Las exclusiones se aplican a las entradas de nivel superior; excluir llamadas a herramientas no quita una herramienta solicitada incrustada en una entrada de permiso retenida.

Las actualizaciones de progreso del asistente forman parte de esa estructura principal. Markdown las lista bajo `Assistant progress` y XML usa un elemento `<assistant-progress>`, para que sigan siendo distinguibles del texto literal del asistente. El proveedor las devolvió condensadas; no las cites como las palabras exactas del asistente. La misma etiqueta, `Assistant Progress`, se usa en la transcripción de texto simple de un enlace compartido.

Las solicitudes de Garcon Script son entradas `tool-calls`, y los resultados de scripts y las actualizaciones de chats hijos o de observación son entradas `tool-results`. Las exportaciones usan una versión con los datos sensibles ocultos. Una solicitud de script conserva su identidad y tipo de herramienta con el código fuente sustituido por `{unavailable: 'redacted'}`, y un resultado de script omite el ID del ejecutor de origen. Las solicitudes mal formadas, mezcladas o sobredimensionadas aparecen como marcadores de posición rechazados con su código de error de marco.

Export lee el registro autoritativo de Garcon a través del servidor autenticado en ejecución. Las referencias nativas de sesión y los metadatos privados del proveedor no se incluyen en la transcripción normalizada. Compartir sigue siendo independiente: Compartir publica una instantánea pública persistente, mientras que export lee el registro privado actual sin cambiar un enlace compartido.

Las exportaciones, los enlaces compartidos y los artefactos de traspaso comparten un límite de cuatro instantáneas de transcripción en curso por controlador. La admisión ocurre antes de leer la instantánea y se mantiene durante la representación. Las solicitudes en exceso fallan con HTTP 503 `TRANSCRIPT_WORK_BUSY` reintentable; no se ponen en cola ni se reintentan automáticamente. Cada Worker de transcripciones también admite como máximo ocho trabajos en espera detrás de su trabajo activo.

## Artefactos de traspaso {#handoff-artifacts}

Crea una proyección XML acotada para resumir todo el chat:

```bash
garcon-cli --runtime controller handoff 1785337200123456 \
  --context-window-size 131072 --output handoff.xml
```

`handoff` es de solo lectura: no crea ningún chat, no cambia ningún agente ni propietario, no inicia ninguna ejecución y no añade ninguna fila a la transcripción.

La ventana de contexto es la capacidad de tokens del modelo que consume el artefacto. Garcon limita el artefacto al 75 % de esa capacidad usando una estimación genérica, dejando margen para las instrucciones y la respuesta. El uso de tokens varía según el modelo.

Cada elemento de origen retenido lleva su ordinal persistente. Los marcadores de hueco y el recibo del archivo revelan las entradas omitidas o abreviadas, la vista y la marca de agua de la transcripción, el uso estimado, el número de bytes y el SHA-256.

Las actualizaciones de progreso del asistente se conservan como elementos `<assistant-progress>`. Con un presupuesto ajustado se clasifican directamente por debajo del texto del asistente y comparten su prioridad con las llamadas read, grep, glob y list.

Usa un artefacto de traspaso para una síntesis completa de alto nivel. Usa la exportación XML completa para enumeración y cita exactas.

## Entrega asíncrona y redirección {#asynchronous-delivery-and-steering}

`resume-async` envía a un chat existente y vuelve en cuanto Garcon lo acepta. El turno sigue visible y se puede detener en la SPA y hereda los ajustes de ejecución guardados del chat de destino.

```bash
garcon-cli --runtime controller resume-async 1785337200123456 \
  "Implement the reviewed changes and run the focused tests."
```

Si el destino está ocupado, el comando sale con `3` sin poner en cola ni redirigir. Pasa `--allow-steer` para entregar en el turno activo en su lugar. `--allow-steer` nunca pone en cola:

```bash
garcon-cli --runtime controller resume-async 1785337200123456 \
  --allow-steer \
  --message-title "New blocker" \
  --message-style error \
  "Also update the migration test."
```

La salida correcta identifica `delivery: new-turn|steer` y el ID de turno aceptado. `--json` emite un sobre versionado con el recibo exacto, la entrega, el chat principal de delegación, el linaje, la instancia del servidor y el espacio de trabajo. Para las redirecciones, `steerAcknowledgement` informa de `submitted` cuando Garcon escribió la orientación sin un recibo del proveedor, o de `confirmed` cuando el proveedor la confirmó. La salida simple señala los envíos no confirmados. Ninguna de las dos confirmaciones garantiza que el modelo siguiera la orientación. Garcon limita los reintentos cuando se produce una condición de carrera entre la ejecución y la redirección. Comprueba la respuesta antes de reenviar orientación no confirmada.

A través de una puerta de enlace de ejecutor, ambos comandos de reanudación leen primero una instantánea de un mensaje. El chat debe estar dentro del ámbito y el llamador necesita **Metadatos de chat** y **Leer transcripciones**. Ambos intentan entonces Run, que requiere **Iniciar y reanudar chats**, incluso cuando el chat está ocupado.

- `resume-async` hereda el modo de permisos guardado, incluidos `manualBypass` y `bypassPermissions`. Un chat inactivo puede iniciar sin **Controlar chats en ejecución** ni autoridad para responder a solicitudes de permiso del proveedor.
- `--allow-steer` cambia solo la entrega cuando el destino está ocupado. Solo un rechazo definitivo de Run con HTTP 409 `SESSION_BUSY` permite un intento de Steer, que también requiere “Controlar chats en ejecución”. “Controlar chats en ejecución” por sí solo no puede redirigir a través de este comando. Una denegación termina la entrega. Si el turno termina antes de Steer, la CLI puede reintentar el Run original.
- `resume` síncrono del mismo agente nunca redirige. En un chat inactivo guardado con cualquiera de los modos que omiten permisos, selecciona un modo admitido explícitamente con `--permissions` o Run devuelve HTTP 422 `EXPLICIT_BYPASS_REQUIRED`. Un Run reenviado nuevo en un chat ocupado devuelve primero HTTP 409 `SESSION_BUSY`. Un modo explícito usa el catálogo del ejecutor propietario y la época de propiedad actual del chat.
- Leer un recibo requiere “Controlar chats en ejecución”, independientemente de la admisión. Esto también se aplica a `start` síncrono y a `fork` con prompt. Una denegación de recibo no cancela un turno aceptado.

Consulta las [operaciones reenviadas y comprobaciones de permisos](./executor/cli.md#forwarding-allowlist) para ver solicitudes individuales y permisos adicionales como Mantenimiento para las etiquetas.

Las preguntas asíncronas de Codex son mensajes conversacionales, no permisos pendientes. En el navegador, cada pregunta en línea se puede responder de forma independiente mientras el agente sigue trabajando. Las respuestas usan la misma política de redirigir o iniciar que `resume-async --allow-steer`, nunca una cola ni `permission-answer`. La CLI puede enviar una respuesta textual contextual a través de `resume-async --allow-steer`; no hay un comando separado de selección de preguntas.

Las respuestas enviadas siguen siendo mensajes normales de la transcripción. Una respuesta registrada o una redirección correcta no demuestran que el modelo la leyera. Las preguntas se pueden seguir respondiendo después de que termina un turno, pero los controles de una propiedad anterior del agente son de solo lectura. Los borradores de formularios no enviados y el descarte local sobreviven a los cambios de chat dentro de la pestaña, no a las recargas del navegador. La recarga nativa conserva las preguntas estructuradas cuando el historial nativo las proporciona; los registros heredados ambiguos siguen siendo texto en lugar de formularios interactivos supuestos.

Códigos de salida de la CLI:

| Código | Significado |
| --- | --- |
| `0` | El comando se completó correctamente |
| `1` | El turno del agente aceptado falló |
| `2` | Argumentos, selección o solicitud no válidos |
| `3` | Resultado operativo, de transporte, ocupado o no disponible |
| `4` | El turno aceptado se detuvo o su chat se eliminó |
| `130` | El comando de terminal se interrumpió |

## Añadir filas de presentación y detener el turno {#presentation-rows-and-stop}

`add-row` añade una fila persistente solo de presentación sin enviar trabajo al agente. Se excluye del contexto del modelo y de la búsqueda en transcripciones.

```bash
garcon-cli --runtime controller add-row 1785337200123456 \
  --color 7c3aed,c4b5fd \
  --markdown \
  --collapsible \
  --title "Consultation status" \
  "**The architecture review is complete.**"
```

`add-row --json` emite un sobre versionado que contiene la respuesta completa correlacionada del servidor, incluidos el ordinal persistente, la vista de la transcripción, la presentación, el formato, la divulgación, la marca de tiempo y si la fila se añadió o se reprodujo como duplicado.

`stop` interrumpe el turno activo a través del mismo comando que el botón Detener de la SPA:

```bash
garcon-cli --runtime controller stop 1785337200123456
```

`stop --json` emite un sobre versionado con el recibo de detención del ámbito del chat, el resultado autoritativo y el estado de control de ejecución. No inventa un ID de turno afectado cuando el contrato de detención no lo proporciona.

Si existen mensajes en cola, detener pausa la cola. Reanúdala en Garcon antes de enviar un turno directo nuevo. Ctrl-C solo desvincula el terminal y no envía la orden de detener el turno.

## Reglas de conexión {#connection-rules}

La CLI se conecta a un controlador o ejecutor que se ejecuta con la misma cuenta del sistema operativo:

- `--config-dir <directory>` / `GARCON_CONFIG_DIR` selecciona la raíz de configuración (por defecto `~/.garcon`, o `%USERPROFILE%\.garcon` en Windows).
- `--runtime auto|controller|executor` / `GARCON_RUNTIME` selecciona el rol (`auto` por defecto).

Las opciones anulan las variables de entorno; los valores de entorno vacíos se consideran no definidos. Las opciones de espacio de trabajo configuran solo el almacenamiento del controlador. La CLI conoce el espacio de trabajo activo a través del controlador. No usa la URL web del controlador, incluso cuando el receptor web usa `--port 0` o un prefijo de ruta. Actualiza la CLI, el controlador y el worker juntos. `--server` y `--runtime-origin` ya no se aceptan; quítalos de los comandos y de los scripts de inicio. Los archivos `runtime.json` sobrantes de versiones anteriores no se usan y se pueden eliminar; ningún proceso actual de Garcon los lee.

En Linux y macOS, el controlador escucha en `<config-dir>/.ipc/cli.sock` y el ejecutor en `<config-dir>/executor/.ipc/cli.sock`. Los directorios y los sockets son privados del propietario. Cada ruta completa de socket debe caber en **103 bytes**, incluidos el directorio y el nombre del archivo; si no cabe, elige una raíz de configuración más corta. Usa un sistema de archivos que admita sockets Unix locales. Windows nativo usa una tubería con nombre local privada para cada raíz de configuración, cuenta y rol. No hay archivo de detección de puertos, token de portador, proxy, redirección ni alternativa TCP para la conexión local de la CLI. En un contenedor o WSL, ejecuta la CLI en el mismo entorno que su endpoint; compartir una carpeta de configuración por sí solo no comparte una conexión en vivo.

`auto` selecciona solo cuando hay exactamente un endpoint presente. Si ambos están presentes, elige `--runtime controller` o `--runtime executor`, incluso si un endpoint está obsoleto u ocupado. Si no hay ninguno, inicia el rol previsto o corrige la raíz de configuración. Un rol explícito inspecciona solo su propio endpoint. Después de la selección, un endpoint obsoleto, un propietario incorrecto, una puerta de enlace denegada o un controlador desconectado hacen fallar el comando en lugar de seleccionar el otro rol. Un socket obsoleto después de un fallo lo recupera el siguiente proceso legítimo de ese rol, no la CLI. Los diagnósticos van a stderr, no a la salida estándar JSON.

Cada conexión verifica el interlocutor del sistema operativo. La CLI captura la generación del endpoint local y la instancia del controlador antes de ejecutar un comando. No enviará una operación pendiente a través de un endpoint de reemplazo ni la reintentará contra un controlador nuevo. Inicia una invocación nueva para conectarte a la instancia actual; recupera las escrituras ambiguas usando las reglas propias de la operación.

En Unix, `SIGTERM`, `SIGINT`, `SIGHUP` y `SIGQUIT` piden al servidor nativo, al controlador o al ejecutor que se apague de forma ordenada. Repetir estas señales no fuerza una salida. En Windows, Ctrl-C solicita el apagado; Ctrl-Break y cerrar la consola no ejecutan el manejador de apagado de Garcon.

Los controladores y los ejecutores pasan el `GARCON_CONFIG_DIR` resuelto y su `GARCON_RUNTIME` explícito a los subprocesos de proveedores y a los terminales. Los comandos de seguimiento generados y los prefijos de reintento de tickets llevan esa raíz y ese rol explícito. El ejecutor sigue necesitando el permiso independiente de CLI del espacio de trabajo. No debilites las reglas del sandbox del proveedor para llegar a un endpoint local.

Ejecuta `garcon-cli --help` para ver la referencia completa de comandos y opciones.
