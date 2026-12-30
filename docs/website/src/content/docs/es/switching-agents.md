---
title: "Continuar un chat con otro agente"
description: "Cambia de Claude Code a Codex en el mismo chat, comprueba cuándo surte efecto el cambio y configura la compactación para conversaciones largas."
---

Cambia de agente cuando quieras que un agente retome donde lo dejó otro. Garcon conserva el chat y su transcripción. El agente siguiente inicia una sesión de proveedor nueva con el historial que Garcon transfiere. Mantén el mismo ejecutor y la misma carpeta de proyecto para trabajar sobre los mismos archivos, incluidas las ediciones sin commit.

## Rastrear un fallo con Claude Code y corregirlo con Codex {#trace-a-failure-with-claude-code-and-fix-it-with-codex}

1. Elige un proyecto en un ejecutor donde [estén disponibles ambos agentes](/es/agents/). Inicia un chat de Claude Code y pásale el comando de la prueba que falla. Por ejemplo, “Ejecuta `bun test tests/parser.test.ts`. Rastrea el fallo hasta su causa y explica qué hay que cambiar. Deja los archivos sin tocar.”
2. Cuando termine el turno, abre el selector de modelos en el editor de mensajes del mismo chat. Elige **Codex** y un modelo. Comprueba el ejecutor, la carpeta del proyecto y el modo de permisos antes de enviar trabajo.
3. Busca **Codex retomó la conversación de Claude** en la transcripción. Un chat inactivo puede cambiar de inmediato sin enviar un mensaje. Si ves **Al enviar el próximo mensaje, este chat pasará a usar Codex**, el cambio está pendiente. Envía el siguiente prompt para aplicarlo o elige **Cancelar cambio de agente** para seguir con Claude.
4. Pide a Codex: “Verifica el diagnóstico anterior. Añade una prueba de regresión que falle antes de la corrección, corrige la causa y vuelve a ejecutar las pruebas del analizador. Informa de los comandos y los resultados.”
5. Abre [Git Workbench](/es/git/#inspect-and-compare) para revisar juntos la prueba y la implementación. Vuelve a ejecutar la prueba en el terminal del proyecto.

Elige un modo de permisos compatible o conserva el valor predeterminado del agente nuevo. Garcon lo aplica con el cambio. Si el chat está ocupado, el cambio surte efecto con tu siguiente mensaje y deja sin cambios los mensajes anteriores en cola.

## Cambiar en un chat largo {#switch-in-a-long-chat}

Garcon omite el resumen cuando el historial completo que puede transferir cabe dentro de **100 000 tokens estimados**. Los historiales más largos requieren una compactación correcta. Garcon conserva hasta tres turnos recientes junto al resumen. Cuando un solo turno es demasiado grande, Garcon resume el historial disponible y conserva un extracto más corto que da prioridad a tu solicitud más reciente y a los resultados recientes. La transcripción completa permanece en el chat.

En **Configuración > Servidor > Automatización**, activa **Activar la compactación al cambiar de agente**. Elige un **Modelo de compactación** que pueda procesar el contenido del proyecto y selecciona una **Ventana de contexto del modelo de compactación** que el modelo admita (200 000, 500 000 o 1 000 000 tokens). Garcon usa hasta el 75 % de esa ventana para la entrada, dejando espacio para la respuesta y la sobrecarga del proveedor.

Si la compactación falla, Garcon deja la sesión nueva sin iniciar. Comprueba que el modelo de compactación esté disponible. Si la solicitud de resumen supera su ventana de contexto, acorta tu siguiente instrucción o elige una ventana más grande admitida por el modelo. Si ya habías seleccionado un agente nuevo, esa selección permanece en su sitio.

## Elegir cómo continuar {#choose-how-to-continue}

| Objetivo | Acción | Resultado |
| --- | --- | --- |
| Cambiar de agente | Selecciona otro agente y modelo en el editor de mensajes | El mismo chat, sesión de agente nueva con historial heredado |
| Reducir el contexto en la sesión actual | Usa [`/compact`](/es/slash-commands/#compaction-and-handoff) | Compactación nativa donde se admita |
| Iniciar una continuación separada | Envía [`/handoff <prompt>`](/es/executors/handoffs/#continue-in-a-new-chat) | Chat nuevo con contexto compactado |
| Ejecutar en otro equipo | [Selecciona un ejecutor y confirma la carpeta del proyecto](/es/executors/handoffs/#move-a-chat-to-another-executor) | El mismo chat en un equipo donde hayas preparado el checkout y las credenciales |
| Exportar contexto | Usa [`garcon-cli handoff <chat-id> --output handoff.xml`](/es/cli-reference/#handoff-artifacts) | Escribe un artefacto XML acotado y deja el chat sin cambios. Omite `--output` para escribir el XML en la salida estándar. |
