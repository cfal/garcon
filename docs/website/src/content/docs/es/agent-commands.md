---
title: "Comandos escritos por agentes"
description: "Comprende las solicitudes de agente dentro de la conversación de Garcon para identidad, mensajes, trabajo delegado, programaciones y tickets duraderos."
---

Usa [Garcon Script](/es/garcon-script/) para las solicitudes nuevas de los asistentes. Selecciona el script integrado correspondiente mediante **Más acciones > Fragmentos automáticos**, o `All calls` para obtener indicaciones adaptadas a las reglas actuales del chat. Las integraciones existentes aún pueden emitir comandos XML heredados. Los comandos con barra del editor de mensajes y la CLI externa tienen puntos de entrada separados.

## Ubicación y controles {#placement-and-controls}

Pide al asistente que emita un bloque `<garcon-script>` completo en sus propias líneas fuera de los bloques de código delimitados de Markdown. El bloque debe ser lo último en la respuesta del asistente, sin ninguna llamada a herramienta después. Algunos proveedores condensan el texto escrito antes de una llamada a herramienta, y un bloque dentro de ese texto nunca llega a Garcon. Mantén las solicitudes heredadas en mensajes separados, también al final de la respuesta del asistente y sin llamadas a herramienta después. Las actualizaciones de progreso condensadas nunca ejecutan comandos. Los comandos heredados y las operaciones de Script comparten las [reglas de Script](/es/permissions/#script-rules) del ejecutor. Tanto `chat_id()` como `garcon-get-chat-id` funcionan siempre que Script esté activado. Comprueba esas reglas antes de investigar un fragmento de texto o de script antiguo.

## Identidad y mensajes {#identity-and-messages}

Usa `chat_id()` para obtener la identidad actual. Para un destinatario existente, usa `send_message(recipients, body)`. Verifica el destino antes de divulgar contexto del proyecto. Un chat hijo puede usar `reply_parent(body)` para comunicarse con su chat principal.

El agente receptor lee cada mensaje, respuesta o instrucción de reanudación en un bloque `<garcon-message>` independiente. El bloque incluye el ID del remitente y el título guardado de su chat, si están disponibles. Al responder, usa `hide_chat_id=True` para omitir el ID o `hide_name=True` para omitir el título en lo que recibe el agente. Las personas siguen viendo quién respondió.

## Trabajo delegado {#delegated-work}

Pide una revisión acotada con un ámbito explícito y un resultado esperado. Con permiso, un asistente puede solicitar un chat hijo nuevo así.

```xml
<garcon-script>
child = start_child_chat("Review the parser diff without editing files.")
return watch_child_turns([child])
</garcon-script>
```

Comprueba los hijos directos con `list_child_chats()` antes de iniciar otro. Usa `resume_child_chat(chat_id, prompt)` para un seguimiento y `stop_child_chat(chat_id)` para detener el trabajo conservando el chat. Copiar el historial requiere una autoridad independiente y deja los archivos del proyecto en su sitio.

Para un chat sin chat principal, usa `start_chat(prompt)`. Continúa un chat existente con `resume_chat(chat_id, prompt)` y comprueba su campo `delivery`. Un `permission_mode` suministrado al reanudar se aplica a un solo turno. Si cambias de agente al reanudar, Garcon guarda el modo en su lugar. Recoge los resultados con `watch_turns([turn])` o lee uno con `get_turn(turn)`. Estas llamadas tienen [permisos separados](/es/garcon-script/) de las llamadas sobre chats hijos.

Una observación permanece en silencio mientras un ayudante espera un permiso o una respuesta. Si un ayudante puede preguntar, usa tu propia herramienta de shell para hacer una pausa antes de consultar `chat_status`. Espera antes de cada consulta.

Para dos revisiones independientes y un informe combinado, [observa ambos turnos hijos](/es/garcon-script/#collect-two-independent-reviews).

## Programaciones y tickets {#schedules-and-tickets}

Para crear un [prompt programado](/es/schedules/) mediante Python, usa la regla `schedules` para todas las escrituras. Para [tickets](/es/tickets/), lee el registro antes de hacer un cambio que dependa de la revisión, como reclamarlo.

## Resultados y resultados desconocidos {#results-and-unknown-outcomes}

La admisión no es la finalización. Asocia los resultados al chat hijo y al turno solicitados. Usa `watch_child_turns` para recoger los resultados del script. Para un `<garcon-start-agent>` o un `<garcon-resume-agent>` heredado sin `async="true"`, Garcon espera hasta una hora al turno hijo y luego informa `result-unavailable` (`receipt-unavailable`). Es posible que la salida disponible esté incompleta; la eliminación o recarga del chat principal o el reinicio del controlador pueden interrumpir devoluciones de llamada pendientes sin deshacer el trabajo del hijo.

Cuando un resultado es desconocido, inspecciona el trabajo existente antes de emitir un nuevo inicio. Una solicitud nueva puede crear un segundo chat hijo. La [CLI](/es/cli/) expone identificadores exactos de turno cuando la automatización necesita un seguimiento preciso de la finalización.
