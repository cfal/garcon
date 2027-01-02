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
child = start_child_chat(
    "Review the parser diff without editing files.",
    preambles=["task:report"],
    script_permissions={"reply_parent": "allow"},
)
return child["chat_id"]
</garcon-script>
```

Comprueba los hijos directos con `list_child_chats()` antes de iniciar otro. Usa `resume_child_chat(chat_id, prompt)` para un seguimiento y `stop_child_chat(chat_id)` para detener el trabajo conservando el chat. Copiar el historial requiere una autoridad independiente y deja los archivos del proyecto en su sitio.

Para un chat sin chat principal, usa `start_chat(prompt)`. Continúa un chat existente con `resume_chat(chat_id, prompt)` y comprueba su campo `delivery`. Un `permission_mode` suministrado al reanudar se aplica a un solo turno. Si cambias de agente al reanudar, Garcon guarda el modo en su lugar. Un chat hijo en otro ejecutor no puede usar `reply_parent` con el ámbito predeterminado "Solo este ejecutor".

Cada inicio o reanudación devuelve un recibo de admisión con `chat_id`, no la finalización. Pide a los chats hijos un resultado breve con `reply_parent`. Inspecciona el progreso con `chat_status` y `read_chat(chat_id, limit=3, text_limit=200)`: running significa que sigue trabajando; `last_turn` significa falló o se interrumpió; idle sin ese campo significa que terminó o está esperando. Una fila de error explica la razón si el agente la registró. Usa `read_chat` para la respuesta completa. El silencio no demuestra nada: un fallo o límite de uso no informa a nadie.

Para dos revisiones independientes y un informe combinado, [recoge dos revisiones independientes](/es/garcon-script/#collect-two-independent-reviews).

## Programaciones y tickets {#schedules-and-tickets}

Para crear un [prompt programado](/es/schedules/) mediante Python, usa la regla `schedules` para todas las escrituras. Para [tickets](/es/tickets/), lee el registro antes de hacer un cambio que dependa de la revisión, como reclamarlo.

## Resultados y resultados desconocidos {#results-and-unknown-outcomes}

La admisión no es la finalización. Asocia los resultados al chat hijo solicitado. Usa `reply_parent` para el informe del chat hijo y `read_chat` para inspeccionar su última respuesta o error. Para un `<garcon-start-agent>` o un `<garcon-resume-agent>` heredado sin `async="true"`, Garcon espera hasta una hora al turno hijo y luego informa `result-unavailable` (`receipt-unavailable`). Es posible que la salida disponible esté incompleta; la eliminación o recarga del chat principal o el reinicio del controlador pueden interrumpir devoluciones de llamada pendientes sin deshacer el trabajo del hijo.

Cuando un resultado es desconocido, inspecciona el trabajo existente antes de emitir un nuevo inicio. Una solicitud nueva puede crear un segundo chat hijo. La [CLI](/es/cli/) expone identificadores exactos de turno cuando la automatización necesita un seguimiento preciso de la finalización.
