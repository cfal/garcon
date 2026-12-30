---
title: "Garcon Script"
description: "Permite que un asistente llame a funciones de Garcon desde un chat, prueba una solicitud de identidad del chat y diagnostica operaciones bloqueadas."
---

Garcon Script permite que un asistente en vivo llame a funciones de Garcon desde un chat. El ejecutor de origen incluye el evaluador de Python. No se necesita una instalación de Python del sistema. Las [reglas de Script](/es/permissions/#script-rules) de cada ejecutor deciden qué solicitudes se ejecutan, preguntan primero o se rechazan.

## Probar una solicitud de solo lectura {#try-a-read-only-request}

1. Abre **Configuración > Servidor > Ejecutores** y elige **Permisos** junto al ejecutor que ejecuta el chat. Local empieza con reglas **Privilegiado**. Cualquier preajuste excepto Desactivado permite `chat_id()`.
2. Abre un chat guardado en ese ejecutor. Cuando quieras orientación adaptada a este chat, selecciona el preámbulo opcional `Script: all calls` en **Más acciones > Configurar preámbulos**. Enumera las funciones que permiten las reglas actuales. Los demás preámbulos `Script:` incluidos ofrecen orientación específica para Captain, agentes, tareas, mensajes, programaciones, tickets, Amp, Manager y flujos de trabajo.
3. Confirma que el ejecutor esté listo.
4. Pide al asistente que devuelva su propio ID de chat mediante Garcon Script. Su respuesta debe contener un único bloque como este.

```xml
<garcon-script>
return chat_id()
</garcon-script>
```

El asistente debe poner las etiquetas de apertura y cierre en líneas separadas fuera de los bloques de código delimitados de Markdown. El bloque debe ser lo último en la respuesta del asistente, sin ninguna llamada a herramientas después. Algunos proveedores condensan el texto escrito antes de una llamada a herramientas, y un bloque dentro de ese texto nunca llega a Garcon. Pegar el ejemplo en el editor de mensajes no lo ejecuta. Mantén los comandos heredados fuera de la misma respuesta. Las actualizaciones de progreso condensadas nunca ejecutan comandos.

## Recopilar dos revisiones independientes {#collect-two-independent-reviews}

Abre un chat guardado en un proyecto de Git con un commit para revisar. Mantén el checkout en el mismo commit para ambos revisores. Establece `run_child_chats` en **Permitir** o aprueba los inicios en **Estándar**. Listar chats hijos, observar turnos y leer sus resultados funciona siempre que Script esté activado.

Ambos chats hijos empiezan de cero en el proyecto del chat principal con su agente y su modo de permisos del proveedor. El ejemplo añade una restricción de Script que desactiva los scripts de los chats hijos. Para imponer el acceso de solo lectura, usa un entorno de ejecución de solo lectura. Los prompts por sí solos no pueden impedir escrituras.

Pide al asistente que ejecute el siguiente bloque una vez, espere ambos informes y luego devuelva una lista deduplicada de hallazgos con ubicaciones de archivos y cualquier laguna en la cobertura.

```xml
<garcon-script>
scope = "Inspect HEAD with git show HEAD. Read only. Do not edit files or run tests. "
correctness = start_child_chat(
    scope + "Find correctness regressions. Cite files and lines.",
    title="Correctness review",
    script_permissions="off",
)
coverage = start_child_chat(
    scope + "Find missing test cases. Cite files and expected behavior.",
    title="Coverage review",
    script_permissions="off",
)
turns = [correctness, coverage]
watch = watch_child_turns(turns)
return {"turns": turns, "watch_id": watch["watch_id"]}
</garcon-script>
```

Cada inicio devuelve un `chat_id` y un `turn_id` cuando Garcon acepta el trabajo. Conserva ambos pares y el `watch_id`. La observación espera hasta una hora y entrega los dos resultados más tarde, en el orden de las solicitudes, con el título de cada chat hijo y su texto completo. Cuando ambos textos no caben en un resultado, cada uno recibe la misma parte y conserva un `next_offset`.

Para un informe truncado o ausente, pide al asistente que llame a `get_child_turn(turn)` con el recibo guardado. Lee desde el byte cero y pasa cada `next_offset` como `offset` hasta que desaparezca. Comprueba `status` e `incomplete` antes de combinar los hallazgos. Señala explícitamente la salida ausente. Si falta un recibo, comprueba `list_child_chats()` para ver los títulos de revisión y los ID de turno iniciales antes de lanzar algo de nuevo.

Usa [Flujos de trabajo](/es/workflows/) para simular y repetir una revisión con una decisión humana explícita.

## Trabajar con cualquier chat dentro del ámbito {#work-with-any-chat-in-scope}

`start_chat(prompt, **options)` crea un chat independiente. Iniciar, reanudar y detener cualquier chat requiere `run_chats`, incluso para un chat hijo directo. Un chat independiente no tiene chat principal, registro de lanzamiento ni `ref`. Omite `preambles` para aplicar los valores predeterminados de su proyecto, agente y etiquetas. Pasa `[]` para no usar ninguno. Un chat hijo no recibe ninguno por defecto.

`resume_chat(chat_id, prompt, **options)` inicia otro turno en un chat existente. Rechaza el chat que hace la llamada. Al cambiar de agente, los ajustes omitidos de modo de permisos y nivel de razonamiento se transfieren cuando son compatibles. Para cada ajuste no compatible, se aplica el valor predeterminado del agente nuevo. El modo de permisos resuelto no puede superar el del llamador, incluso cuando se hereda o se elige por defecto. Ambas llamadas de reanudación devuelven `{chat_id, turn_id, delivery}`. La entrega es `started` o `steered`. Ambas llamadas aceptan `agent_id`, `provider_id`, `endpoint_id`, `model`, `reasoning_effort` y `permission_mode`. Los ajustes omitidos siguen vigentes. Usa `allow_steer=True` sin ajustes para redirigir un turno en ejecución. El receptor ve el ID de chat del remitente.

Ambas llamadas de inicio aceptan `project_path`, `tags` y `endpoint_id`. Da estilo a un prompt de inicio o reanudación con `message_title`, `type`, `color` y `collapsible`. La presentación solo afecta a la transcripción. Un inicio o un cambio de ajustes fuera del proyecto del llamador necesita una aprobación por llamada. Otro ejecutor cuenta como otro proyecto. Cambiar de agente o elevar el modo de permisos de un chat con un agente no comparable también necesita una aprobación. Los agentes de API directa en modo Predeterminado pueden cambiar entre ellos según la regla normal. Solo un llamador que ejecuta herramientas en un modo que omite permisos en el mismo ejecutor puede saltarse la aprobación adicional. Se rechaza un modo más amplio que el del llamador.

Usa `watch_turns(turns, *, ref?, type?, color?, title?, collapsible?)` y `get_turn(turn, *, offset?, limit_bytes?)` para leer turnos exactos en cualquier chat dentro del ámbito del ejecutor. Ambos requieren `read_chats`, incluso para tus propios chats hijos. Devuelven los mismos resultados que las llamadas para chats hijos.

`stop_chat(chat_id)` detiene solo el turno que se estaba ejecutando cuando comenzó la llamada. Rechaza el chat que hace la llamada y todos sus ancestros. Los mensajes en espera se pausan.

## Iniciar un flujo de trabajo {#start-a-workflow}

Pide al asistente que llame a `list_saved_workflows()` y luego inicie el ID elegido con `start_child_workflow(workflow=workflow_id, inputs=...)`. También puede proporcionar un flujo de trabajo completo con `source=`. Revisa cualquier solicitud de aprobación de comandos, ubicaciones y modos de permisos. Un chat puede iniciar una ejecución de forma independiente de su propio turno. Usa `list_child_workflows()` y `get_child_workflow(run_id)` para seguirla, o `stop_child_workflow(run_id)` para detenerla.

Un flujo de trabajo envía al chat que lo inició un informe cuando termina. También envía un aviso cuando un paso fallido, un resultado desconocido o un límite de lanzamientos detiene el avance. Las preguntas esperan en silencio. El asistente puede leer las preguntas abiertas y los pasos fallidos con `get_child_workflow`, responder con `answer_child_workflow` y reintentar dos veces un paso de chat o comando elegible con `retry_child_workflow`. La vista de ejecución muestra quién respondió. Revisa allí los resultados desconocidos, eleva los límites de lanzamientos y aprueba omitir permisos o usar destinos nuevos.

## Escribir un bloque {#write-a-block}

Usa Python síncrono con bucles acotados y llamadas directas a funciones. Un `chat_id` inicial puede ser posicional. Pasa los demás argumentos opcionales por palabra clave. Las importaciones, `await` y el acceso arbitrario al sistema no están disponibles. Cuando Script está activado, un asistente puede usar `return list_child_chats()` para comprobar el trabajo existente antes de solicitar otro chat hijo.

Para funciones reutilizables e instrucciones específicas de cada rol, [importa un preámbulo de Python](/es/preambles/#shipped-preambles). Consulta la [referencia de funciones](https://github.com/cfal/garcon/blob/main/docs/garcon-script-reference.md) para ver las firmas y los límites.

## Responder a otro chat {#respond-to-another-chat}

Usa `chat_status(chat_id=target)["pending_requests"]` para inspeccionar las solicitudes pendientes del agente. Comprueba la entrada de la herramienta antes de usar `answer_permission(target, request_id, "allow")` o denegar con `"deny"`. Para las preguntas, usa `answer_question(target, request_id, answers)` con una entrada por pregunta que contenga `question_id` y `option_ids`. Si `free_text` es verdadero, puedes enviar `text` con una lista vacía de opciones. Si `notes` es verdadero, puedes añadir `notes` a las opciones seleccionadas. Actualiza el estado si la solicitud ha cambiado.

## Si una solicitud se atasca {#if-a-request-stalls}

Comprueba las [reglas de Script](/es/permissions/#script-rules) del ejecutor, las aprobaciones pendientes y la conexión masiva del ejecutor. Una regla establecida en **Preguntar** espera una decisión en el chat, y los turnos desatendidos no pueden responder a las solicitudes de Preguntar. Una solicitud que nombra un chat en otro equipo necesita un ámbito de Script más amplio. Un bloque rechazado termina con un enlace a los permisos del ejecutor. Un resultado desconocido puede significar que un cambio ya ocurrió. Comprueba el chat, el ticket o la programación de destino antes de repetir una escritura o cambiar a un comando heredado. Los bloques validados aparecen en el chat como filas **Ejecutar garcon-script** emparejadas con resúmenes de resultados acotados. Los enlaces compartidos, las exportaciones y las lecturas de la CLI ocultan el código fuente del script.
