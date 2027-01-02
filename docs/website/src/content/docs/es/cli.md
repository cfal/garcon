---
title: "Flujos de trabajo con la CLI"
description: "Descubre ejecutores y modelos, inicia chats visibles, espera turnos exactos e inspecciona resultados inciertos a través de la CLI de Garcon."
---

La CLI nativa de Rust se distribuye junto al controlador y al ejecutor. Los binarios de la versión se ejecutan sin Bun ni una cadena de herramientas de Rust. La CLI opera chats visibles normales de Garcon a través de un controlador en ejecución. Ejecuta `garcon-cli` con la misma cuenta del sistema operativo que el controlador o el ejecutor. Descubre los agentes, modelos y proveedores exactos en lugar de adivinar los ID.

## Entorno de ejecución y destino de ejecución {#runtime-and-execution-target}

`--config-dir` selecciona la raíz de configuración local. `--runtime controller|executor|auto` selecciona el origen local autenticado. `--executor local|<uuid>` selecciona dónde se ejecuta el trabajo nuevo a través de ese origen. Estas opciones no son intercambiables.

La CLI se conecta mediante IPC local privado. La selección automática funciona cuando exactamente un rol tiene un endpoint. Si existen ambos, especifica el rol explícitamente. En Docker, ejecuta la CLI dentro del contenedor. Consulta las [reglas de conexión](/es/cli-reference/#connection-rules).

El uso de la puerta de enlace remota requiere que las [reglas de CLI](/es/permissions/#cli-rules) del worker permitan la operación y el destino. La administración de ejecutores es un interruptor aparte. Las reanudaciones y bifurcaciones conservan el ejecutor guardado de un chat y rechazan una opción `--executor` de reemplazo.

## Descubrir e iniciar {#discover-and-start}

```sh
garcon-cli --runtime controller executor list --json
garcon-cli --runtime controller list agents --json
garcon-cli --runtime controller list models --executor <executor-id> --agent codex --json
garcon-cli --runtime controller start-async \
  --executor <executor-id> --cwd /srv/project \
  --agent codex --model <model-id> 'Review the changes without editing files.'
```

Los inicios entre ejecutores requieren un destino absoluto explícito `--cwd`. La CLI no expande `~` remoto ni inspecciona esa ruta en su propia máquina. Añade `--parent <chat-id>` para una relación de delegación; no hereda ajustes ni copia contexto.

`start` espera; `start-async` devuelve los ID del chat y del turno aceptados. Ambos crean trabajo visible. `--json` produce resultados estructurados; los diagnósticos van a stderr. Conserva ambos ID para esperar a un turno exacto.

## Reanudar e inspeccionar {#resume-and-inspect}

```sh
garcon-cli --runtime controller resume-async <chat-id> 'Check the regression test.'
garcon-cli --runtime controller status <chat-id> --messages 20
garcon-cli --runtime controller wait <chat-id> --turn <turn-id> --json
garcon-cli --runtime controller stop <chat-id>
```

Para esperar un turno concreto sin que otro posterior dé por terminada la espera, pasa a `wait` el identificador exacto que recibiste al iniciar el turno. `resume-async --allow-steer` permite redirigir un turno activo si el agente lo admite. Las decisiones de permisos requieren identidades de solicitud actuales; obtén un estado nuevo en lugar de aprobar una solicitud obsoleta.

### Reanudar a través de la puerta de enlace de un ejecutor {#resuming-through-an-executor-gateway}

Ambos comandos de reanudación necesitan un chat dentro del ámbito, **Metadatos de chat y fragmentos** y **Leer transcripciones** para la instantánea, y luego **Iniciar y reanudar chats** para Run.

- `resume-async` hereda los permisos guardados, incluidos `manualBypass` y `bypassPermissions`. Con `--allow-steer`, solo un Run ocupado (409 `SESSION_BUSY`) lleva a Steer. Eso también requiere **Controlar chats en ejecución**. Una acción denegada termina el intento.
- `resume` del mismo agente nunca redirige. Para iniciar un turno en un chat guardado con cualquiera de los modos que omiten permisos, elige un modo admitido con `--permissions`.
- **Controlar chats en ejecución** también es necesario para leer recibos. Si el sondeo falla en el mismo controlador después de `start`, `resume` o un `fork` con prompt, la ejecución puede continuar. Comprueba los ID de chat y de turno impresos en stderr antes de volver a enviar. La salida estándar de JSON permanece vacía.

## Familias de referencia {#reference-families}

| Tarea | Comandos |
| --- | --- |
| Catálogos | `list agents`, `list models`, `list providers`, detección de fragmentos |
| Ejecución | `start`, `start-async`, `resume`, `resume-async`, `fork`, `fork-async`, `wait`, `status`, `stop` |
| Contexto | `chats`, `search`, `read`, `export`, `handoff`, `lookup-native-session` |
| Organización | Operaciones de cambio de nombre, etiquetado, archivado y metadatos descritas en la ayuda de la CLI |
| Aprobaciones | `permission-decision`, `permission-answer` |
| Registros de trabajo | `ticket list/read/create/update/claim/release/close` y operaciones relacionadas |
| [Pestañas del navegador](/es/browser/) | `browser open`, `browser snapshot`, `browser release` |
| [Programaciones](/es/schedules/) | `schedule list`, `schedule show`, `schedule history`, `schedule disable` |
| Equipos | `executor list/create/update/connection/wait/enable/disable/delete` y asignación de proveedores |

Consulta la [referencia de la CLI](/es/cli-reference/) para ver ejemplos completos o ejecuta `garcon-cli --help` para ver los comandos de tu compilación instalada.

## Mutaciones y reintentos {#mutations-and-retries}

No reintentes automáticamente la creación de un ejecutor, el inicio de un chat ni otra mutación después de perder su respuesta. Inspecciona primero el estado. Las mutaciones de tickets tienen una identidad de reintento deduplicada específica: conserva el ID de solicitud impreso, el ID del almacén, la carga útil y el entorno de ejecución resuelto. Un rol o ejecutor diferente es una autoridad diferente y no deduplica la escritura original.
