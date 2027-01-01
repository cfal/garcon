---
title: "Proveedores y modelos"
description: "Configura inicios de sesión nativos y perfiles de proveedores de API, selecciona protocolos de endpoint, activa el chat directo y descubre inventarios de modelos."
---

La selección de agente y modelo depende del ejecutor. Elige primero dónde se ejecuta el trabajo y luego una integración y un modelo disponibles en ese equipo.

## Agentes nativos {#native-agents}

Garcon integra Claude Code, Codex, Google Antigravity, Cursor Agent, OpenCode, Amp, Factory Droid, Vercel fx y Pi. Mantén sus CLI, credenciales y configuración nativa en la cuenta del ejecutor que las ejecuta. El catálogo en vivo de Garcon es la autoridad para los modelos, los ajustes de razonamiento, los modos de permisos, las imágenes, la bifurcación y la redirección.

Los flujos de inicio de sesión de Claude Code, Codex y Google Antigravity están en **Configuración > Servidor > Proveedores**. **Otros agentes** cubre las demás integraciones. Se puede usar una suscripción de CLI compatible donde esa CLI lo permita; Garcon no reemplaza las reglas de facturación o autenticación del proveedor.

No todas las integraciones admiten endpoints personalizados ni cada control. Por ejemplo, Claude usa endpoints compatibles con Anthropic Messages; Codex requiere compatibilidad con la API de Responses. No selecciones un endpoint exclusivo de Chat Completions para Codex.

[Vercel fx](/es/agents/#vercel-fx) usa el perfil nativo de fx del ejecutor. Configura las conexiones en el propio fx. Garcon comprueba el inicio de sesión y enumera los modelos desde el directorio de trabajo del ejecutor. Los ajustes de fx específicos del proyecto pueden seleccionar otra conexión cuando empieza un chat.

## Proveedores personalizados {#custom-providers}

En **Proveedores**, añade un perfil de Anthropic Messages o compatible con OpenAI. Un perfil describe una cuenta concreta, una configuración de endpoint y un inventario de modelos, no simplemente una marca de proveedor. Los preajustes incluyen Ollama, OpenRouter, Gemini, Fireworks, Together, Alibaba Cloud y Z.AI.

Introduce el endpoint y las credenciales. En **Disponible en**, selecciona los ejecutores permitidos. Los perfiles nuevos empiezan con **Local** seleccionado, así que desmárcalo para un uso exclusivamente remoto. Elige **Probar desde** por separado para probar el endpoint y obtener modelos, y luego guarda. Los resultados de la detección son datos de borrador hasta que se guardan. Usa perfiles separados para cuentas separadas o inventarios específicos de cada equipo.

Lee las [asignaciones de ejecutores](/es/executors/providers/) antes de compartir un perfil entre equipos. `localhost` en un endpoint siempre significa el ejecutor que hace la solicitud.

## Proxies de proveedores {#provider-proxies}

Para un inicio de sesión nativo, abre **Configurar proxy** bajo los controles de inicio de sesión en **Proveedores** o en la tarjeta de **Otros agentes**. Esto cambia el agente en el ejecutor seleccionado. Para un perfil personalizado, elige **Editar > Configurar proxy** y luego **Aplicar** y **Guardar**. La política del perfil se aplica entre los ejecutores asignados, incluso cuando una CLI nativa usa el perfil.

| Modo | Comportamiento |
| --- | --- |
| Heredar | Usa el entorno de proxy del ejecutor. Es el valor predeterminado. |
| Directo | Borra las variables de proxy del agente y evita los proxies en las llamadas directas a la API. |
| Personalizado | Introduce un origen de proxy HTTP como `http://proxy.example:3128` para destinos HTTP o HTTPS. Para conectarte directamente con un protocolo, deja vacío el campo de proxy correspondiente. |

Los proxies personalizados usan CONNECT para los destinos HTTPS. Omite credenciales y rutas. La lista predeterminada de excepciones es `localhost,127.0.0.1`. Los procesos de agentes existentes conservan su entorno de lanzamiento. Las herramientas que inicien pueden heredarlo.

**Probar desde “nombre del ejecutor”** y **Obtener modelos** protegen las claves guardadas cuando el proxy del borrador es distinto. Verifica la ruta antes de guardar o proporciona una clave explícita para la prueba. Un proxy puede leer el tráfico HTTP sin cifrar.

## Chat directo {#direct-chat}

El chat directo está desactivado por defecto. Activa **Configuración > Aplicación > Comportamiento > Permitir chats directos** para conversaciones solo de modelo a través de Anthropic Messages, OpenAI Responses o Chat Completions. Los chats directos conservan una vinculación con el proyecto y pueden recibir contexto proporcionado explícitamente, pero no tienen herramientas del sistema de archivos de agentes de programación.

Las menciones de archivos, los prompts, los scripts y los mensajes aún pueden enviar contenido del proyecto al modelo. Usa una integración de agente cuando la tarea necesite ejecutar herramientas.

## Ventanas de contexto de Claude {#claude-context-windows}

Claude Code requiere la versión 2.1.238 o posterior. Un ID de modelo que termina en `[Nk]`, con N entero de 100 a 1000 ambos inclusive, configura una ventana de compactación automática por chat en miles de tokens. El tope debe reflejar el límite de entrada admitido, no la entrada más la salida. Los inventarios de proveedores personalizados deben incluir el ID exacto con esa anotación.

Los ID `[1m]` existentes conservan la política de compactación nativa de Claude. Inicia una sesión nueva para verificar una ventana cambiada.

## Falta un modelo {#a-model-is-missing}

Comprueba el ejecutor seleccionado, si está listo, el inicio de sesión nativo, la asignación del proveedor, el protocolo del endpoint y el inventario de modelos guardado. Actualiza la detección en ese equipo. Un modelo listado en Local no está disponible automáticamente en un ejecutor remoto. Consulta [Modelos locales](/es/local-models/) para las comprobaciones específicas de Ollama.
