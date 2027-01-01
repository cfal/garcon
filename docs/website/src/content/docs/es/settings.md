---
title: "Referencia de Configuración"
description: "Localiza las preferencias de interfaz locales del navegador y los ajustes del servidor para proveedores, automatización, notificaciones, GitHub y ejecutores."
---

Las preferencias de la aplicación se aplican al navegador actual. La mayoría de los ajustes de Servidor se comparten entre clientes, pero las notificaciones del navegador son locales de cada navegador. Usa el campo de búsqueda para localizar un ajuste por su etiqueta. También encuentra reglas de Script, la administración de ejecutores y los nombres de ejecutores, y abre el control correspondiente.

## Aplicación {#app}

| Sección | Controles |
| --- | --- |
| Apariencia | Idioma, tema, tipografía y presentación del espacio de trabajo |
| Comportamiento | Permitir chats directos (desactivado por defecto), sonido al completar tareas y recuperación de archivos |
| Atajos de teclado | Combinaciones de teclado, preferencias de envío y redirección del editor de mensajes, y referencia de comandos |

Garcon sigue el idioma de tu navegador y usa inglés cuando no tiene una traducción para ese idioma. Para elegir un idioma tú mismo, usa **Apariencia > Idioma** o el menú de la página de inicio de sesión. La página se recarga y se pierden los archivos adjuntos sin enviar. Las respuestas de los agentes, los nombres de herramientas y los detalles de errores permanecen en su idioma original.

Cambiar una preferencia de Aplicación en tu equipo portátil no configura un teléfono ni otro perfil de navegador. Borrar los datos del sitio puede eliminar estas preferencias y los borradores locales de recuperación.

Usa el engranaje de cualquier editor de archivos, flujos de trabajo, fragmentos de texto, fragmentos de script o prompts programados para cambiar el tamaño de letra y el modo Vim en todos los editores. Los fragmentos de texto y los prompts programados comparten los ajustes de salto de línea (activado por defecto) y números de línea (desactivados por defecto). Los fragmentos de script de Python usan los ajustes de código.

## Servidor {#server}

| Sección | Controles |
| --- | --- |
| Proveedores | Inicio de sesión en Claude Code, Codex y Google Antigravity, perfiles personalizados, [proxies](/es/providers/#provider-proxies), modelos y asignaciones de ejecutores |
| Autenticación | Cerrar sesión, cambiar el nombre de usuario o la contraseña |
| Otros agentes | Estado y configuración específicos del ejecutor para otras integraciones nativas |
| General | Búsqueda en transcripciones, comportamiento de inserción de chats fijados, patrones para ocultar comandos de Bash y título de la aplicación |
| Automatización | Títulos automáticos, compactación al cambiar de agente, mensajes de commit, mejora de prompts y plantilla del chat de tickets |
| Notificaciones | [Notificaciones del navegador](/es/notifications/#browser-notifications) para este navegador y configuración de Telegram |
| GitHub | [Estado de GitHub CLI](/es/pull-requests/#check-github-cli-status) para cada ejecutor |
| Ejecutores | Conexiones de equipos, disponibilidad y [reglas de Script y CLI](/es/permissions/#script-rules) para cada equipo y para ejecutores nuevos |
| Navegador | Valores predeterminados y reglas por sitio para el acceso de agentes, las subidas y las descargas en pestañas del navegador del ejecutor |

Abre **Más acciones** en la barra lateral para acceder a **Fragmentos** y **Prompts programados**.

## Ubicación de la generación {#generation-placement}

Las preferencias de generación única pueden seleccionar un ejecutor, un agente, un proveedor, un modelo y un nivel de razonamiento. La generación automática usa Local. Un modelo de generación remoto seleccionado explícitamente no traslada la operación subyacente del repositorio: un mensaje de commit se puede generar en B mientras Git permanece en A.

Las selecciones de ejecutor o modelo no disponibles requieren reparación. No asumas que Garcon enviará silenciosamente la tarea a otro proveedor. La generación de títulos y la mejora pueden enviar el prompt o texto relacionado con el proyecto al modelo configurado, incluido el primer comando de Shell o la nota cuando los títulos automáticos están activados.

## Cambios de cuenta {#account-changes}

Cambiar el nombre de usuario o la contraseña requiere la contraseña actual. Si el cambio se completa, la pestaña que lo envió mantiene la sesión y se revocan los tokens de navegador anteriores; los demás dispositivos pueden necesitar iniciar sesión de nuevo. Cerrar sesión afecta a la sesión actual del navegador y a sus pestañas compartidas, no a todos los dispositivos ni a los procesos en ejecución.

Lee [seguridad](/es/security/) antes de exponer el controlador de forma remota o activar permisos potentes de CLI para workers.
