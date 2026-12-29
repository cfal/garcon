---
title: "Integraciones de agentes"
description: "Elige entre agentes de programación nativos, el chat directo y Shell, con instalación local al ejecutor y controles que tienen en cuenta las capacidades."
---

Selecciona un ejecutor antes que un agente. El equipo debe tener el ejecutable del agente, el inicio de sesión nativo y las herramientas del proyecto. El catálogo en vivo de Garcon determina los modelos disponibles, los modos de permisos, los controles de razonamiento, los archivos adjuntos y las operaciones de sesión.

## Opciones de integración {#integration-choices}

| Integración | Ubicación de configuración | Ejecución |
| --- | --- | --- |
| Claude Code | Configuración > Servidor > Proveedores | Sesión nativa de Claude, con inicio de sesión o endpoint de Anthropic Messages compatible |
| Codex | Configuración > Servidor > Proveedores | Sesión nativa de Codex, con inicio de sesión o endpoint de Responses compatible |
| Google Antigravity | Configuración > Servidor > Proveedores | CLI de Antigravity e inicio de sesión de Google o clave de API de Gemini |
| Cursor Agent | Configuración > Servidor > Otros agentes | CLI de Cursor y autenticación locales del ejecutor |
| OpenCode | Configuración > Servidor > Otros agentes | Configuración y proveedores de OpenCode locales del ejecutor |
| Amp | Configuración > Servidor > Otros agentes | CLI de Amp e inicio de sesión locales del ejecutor |
| Factory Droid | Configuración > Servidor > Otros agentes | CLI de Factory e inicio de sesión locales del ejecutor |
| Vercel fx | Configuración > Servidor > Otros agentes | CLI de fx, inicio de sesión y configuración de modelos locales del ejecutor |
| Pi | Configuración > Servidor > Otros agentes | CLI de Pi y configuración locales del ejecutor |
| Chat directo | Configuración > Aplicación > Comportamiento > Permitir chats directos (desactivado por defecto), y luego Servidor > Proveedores | Conversación directa con el modelo sin una sesión de herramientas de agente de programación nativo |
| Shell | Selecciona Shell al crear un chat | Comandos de shell o Notes del ejecutor; los comandos no requieren credencial de modelo |

El contenedor oficial incluye las CLI nativas. Para paquetes precompilados y compilaciones desde el código fuente, instala las CLI que necesites en cada ejecutor y comprueba el `PATH` de la cuenta de servicio. **Otros agentes** muestra el estado y el comando de inicio de sesión de cada integración, no un interruptor de activación. Para agentes sin una acción de inicio de sesión gestionada, inicia sesión desde un terminal en el ejecutor con la misma cuenta del sistema operativo que ejecuta Garcon.

## Claude Code {#claude-code}

Usa Claude Code 2.1.238 o posterior. `CLAUDE_BINARY` anula la detección del ejecutable. Proveedores muestra el estado de autenticación nativa y los controles de inicio de sesión. Los endpoints personalizados deben usar un protocolo de Anthropic Messages compatible; un endpoint de Chat Completions no es intercambiable.

Los sufijos de ventana de contexto como `[200k]` dependen de la versión y el modelo de Claude configurados. Usa el catálogo en vivo en lugar de inventar un sufijo. Consulta [Proveedores y modelos](/es/providers/#claude-context-windows).

En los modelos actuales de Claude, una actualización de progreso llega como un bloque de razonamiento. Garcon lo trata como una actualización de progreso solo cuando se cumplen las cinco condiciones en la misma respuesta: la visualización del razonamiento es `updates`, el ID de solicitud empieza por `req_`, el nombre del modelo empieza por `claude-`, y el bloque tiene una firma no vacía y un texto no vacío. El razonamiento de otros proveedores sigue siendo razonamiento salvo que una puerta de enlace imite las cinco condiciones. Amazon Bedrock y las puertas de enlace que eliminan el ID de solicitud no cambian: sus bloques de razonamiento siguen siendo razonamiento. Una puerta de enlace que reescribe las solicitudes para pedir resúmenes de razonamiento puede hacer que esos resúmenes aparezcan como actualizaciones de progreso.

## Codex {#codex}

Usa Codex 0.180.0 o posterior. Conecta Codex en Proveedores en el ejecutor previsto. `GARCON_CODEX_CLI` anula el ejecutable nativo. Los proveedores personalizados requieren un endpoint compatible con Responses. Descubre los valores de razonamiento y de permisos en el catálogo; no todos los modelos aceptan todos los niveles de razonamiento.

Detén un turno de Codex que se ejecute con acceso completo antes de elegir un modo de permisos más restrictivo.

Codex ofrece compactación nativa a través de Garcon. Una recarga de sesión nativa lee la sesión almacenada de ese agente; no recupera el inicio de sesión ni los archivos de otro equipo.

## Google Antigravity {#google-antigravity}

Instala la CLI de Antigravity (`agy`) en el ejecutor. Inicia sesión a través de Proveedores o define `GEMINI_API_KEY` en ese equipo. Usa `GARCON_ANTIGRAVITY_BINARY` si el ejecutable está fuera de la ruta de búsqueda de la cuenta de servicio. `GARCON_ANTIGRAVITY_AUTH_METHOD` tiene por defecto `gemini-api-key` cuando la clave está presente y `oauth-personal` en caso contrario. Consulta [configuración](/es/configuration/#native-executables-and-environment) para otros métodos de inicio de sesión.

## Cursor Agent {#cursor-agent}

Instala Cursor Agent e inicia sesión en su CLI en el ejecutor. `GARCON_CURSOR_BINARY` anula la detección; `CURSOR_API_KEY` puede suministrar la clave de API nativa. Un inicio de sesión en el navegador en el controlador no configura el entorno de la CLI remota.

## OpenCode {#opencode}

Instala OpenCode y configura sus proveedores en el equipo de ejecución. Su configuración nativa y su base de datos de sesiones permanecen en el ejecutor. OpenCode ofrece compactación nativa. Detén un turno que se ejecute en Omitir permisos o Aceptar cambios antes de elegir un modo de permisos más restrictivo. En Docker, conserva sus volúmenes de datos y estado de XDG en lugar de asumir que se monta un directorio de configuración del host.

## Amp {#amp}

Instala Amp y autentica su CLI en el ejecutor. `AMP_BINARY` selecciona un ejecutable diferente. La integración actual ofrece el modo “Omitir permisos”; no deduzcas que Garcon añade los mismos controles de planificación, aprobación o endpoints que ofrecen otras integraciones.

## Factory Droid {#factory-droid}

Instala Factory Droid y autentica su CLI nativa en el ejecutor. `FACTORY_BINARY` anula su ejecutable. Mantén sus credenciales e historial nativos con la cuenta de ejecución, incluidos los volúmenes de worker independientes en Docker.

## Vercel fx {#vercel-fx}

Instala [Vercel fx v0.0.20](https://github.com/vercel-labs/fx/releases/tag/v0.0.20) y ejecuta `fx login` o configura una conexión de modelo en el ejecutor seleccionado. Define `GARCON_FX_BINARY` si otro programa usa el mismo nombre. El contenedor oficial incluye fx.

Los chats aceptan texto y se ejecutan en el modo `ask` de fx. Puedes aprobar herramientas, redirigir un turno en ejecución, detenerlo y reanudar la sesión. **Volver a cargar desde el historial nativo** requiere la versión v0.0.20 y acceso exclusivo a la sesión. Las bifurcaciones usan la transcripción de Garcon y dejan la sesión nativa en su sitio. Elige un agente diferente para las tareas de una sola consulta en Automatización.

## Pi {#pi}

Instala Pi y configura las credenciales en su CLI nativa en el ejecutor. `GARCON_PI_BINARY` o `PI_BINARY` selecciona su ejecutable. `PI_CODING_AGENT_DIR` cambia el directorio de datos predeterminado `~/.pi/agent`. `PI_CODING_AGENT_SESSION_DIR` anula solo el directorio de sesiones. Conserva esa ubicación si necesitas el historial nativo después de un reemplazo o una migración.

Pi no tiene paso de aprobación, por lo que sus herramientas se ejecutan con los derechos de la cuenta que ejecuta el ejecutor en todos los modos de permisos.

## Chat directo y Shell {#direct-chat-and-shell}

El chat directo usa endpoints configurados de OpenAI Responses, OpenAI Chat Completions o Anthropic Messages para conversar. No es el agente nativo ejecutando herramientas del proyecto. Los [modelos locales](/es/local-models/) usan endpoints compatibles a través del ejecutor seleccionado.

[Shell y Notes](/es/shell/) ofrecen turnos de comandos registrados y notas sin una sesión de agente de programación. La detección de Shell está disponible en Linux y macOS, no en los ejecutores de Windows. La generación automática de títulos con IA es un ajuste separado y aún puede llamar a un modelo.

## Verificar una integración {#verify-an-integration}

Selecciona el equipo y el agente, confirma que aparece un modelo y luego envía una tarea de solo lectura en un proyecto conocido. Si falla, comprueba el ejecutable, el inicio de sesión, la asignación del endpoint y las herramientas del proyecto desde el terminal de ese equipo. Un inicio de sesión de CLI correcto en Local no demuestra que la misma integración funcione de forma remota.
