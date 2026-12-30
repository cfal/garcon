---
title: "Crear y ejecutar chats"
description: "Elige un equipo, un proyecto, un agente y un modelo, adjunta contexto y gestiona las aprobaciones mientras ejecutas un chat en Garcon."
---

Un chat reúne en un mismo lugar las instrucciones, los ajustes del agente, las llamadas a herramientas, las aprobaciones y los resultados de un frente de trabajo. Su ejecutor y su directorio de proyecto determinan dónde ocurren las operaciones de herramientas.

## Componer una tarea útil {#compose-a-useful-task}

Elige el agente y el modelo exacto del catálogo del ejecutor seleccionado. Configura el nivel de razonamiento y el modo de permisos solo donde la integración los admita. Especifica el resultado previsto, los archivos relevantes, las restricciones y cómo debe comprobarse el éxito.

Usa las menciones de archivo con `@` para aportar contexto del proyecto. La resolución de archivos usa el equipo seleccionado, no el sistema de archivos de tu navegador. Adjunta imágenes cuando el proveedor y el modelo seleccionados las admitan. Revisa el contexto expandido antes de enviar secretos o archivos grandes a un proveedor.

Los preámbulos aportan instrucciones reutilizables; los fragmentos insertan texto editable. Ninguno debería ocultar la tarea real. Consulta [preámbulos](/es/preambles/) y [fragmentos](/es/snippets/).

## Seguir un turno {#follow-a-turn}

La transcripción conserva los mensajes del usuario, la salida del asistente y la actividad de herramientas tipada. Expande una llamada a herramienta para inspeccionar sus argumentos y su resultado. La visibilidad del razonamiento y la agrupación de herramientas son preferencias de presentación, no cambios en lo que ejecutó el agente.

Claude a veces responde en una actualización de progreso: una nota breve y condensada que te escribe antes de una llamada a herramienta. Garcon muestra esas notas como respuestas normales del asistente, tanto si el razonamiento es visible como si no. Aparecen en la vista previa de la barra lateral, en la búsqueda, en los enlaces compartidos y las exportaciones, y en `garcon-cli read`. Como el proveedor las devuelve condensadas, Garcon nunca trata una de ellas como un comando, como la respuesta final del turno ni como el resultado de un chat hijo.

Usa el escudo del proveedor para los permisos de herramientas del agente. Las [reglas de Script](/es/permissions/#script-rules) del ejecutor deciden qué solicitudes del asistente se ejecutan, piden permiso antes o se rechazan. Para restringirlas en un solo chat, abre **Permisos de Script** en los controles del editor de mensajes o en **Nuevo chat**. La elección solo quita acceso y permanece con el chat. Consulta [Permisos de Script en un chat](/es/permissions/#script-permissions-in-a-chat). Responde a las solicitudes de permiso, las preguntas estructuradas y las aprobaciones de Script directamente en la transcripción. Verifica el comando, el directorio y el alcance propuestos antes de aprobar. Las opciones para salir del plan dependen del agente. Una solicitud obsoleta o sin conexión puede necesitar una conexión actualizada antes de que Garcon pueda aceptar una decisión.

## Enviar mientras el trabajo está en curso {#send-while-work-is-running}

Usa la cola para los turnos de seguimiento. Usa la redirección solo cuando la integración admita inyectar indicaciones en el turno actual. Detén o interrumpe de forma deliberada cuando el trabajo actual no deba continuar. Estos controles tienen efectos distintos; consulta [colas y redirección](/es/queues-and-steering/).

Cuando [cambias de agente en el mismo chat](/es/switching-agents/), el agente nuevo inicia una sesión nueva con el historial heredado. Si el editor de mensajes muestra un cambio pendiente, tu siguiente mensaje lo aplica. Elige **Cancelar cambio de agente** para mantener el agente actual.

## Terminar y conservar el trabajo {#end-and-retain-work}

Lee la respuesta final, inspecciona el diff real y ejecuta las comprobaciones pertinentes. El mensaje de finalización de un agente no es prueba de que su código superó las pruebas de tu proyecto. Cambia el nombre o etiqueta el resultado y luego archiva el chat para buscarlo más tarde.

Bifurca para explorar otro enfoque, o haz un traspaso a una continuación con contexto acotado. Exporta o comparte únicamente el material que pretendas divulgar. Consulta [historial y uso compartido](/es/history-and-sharing/).

## Borrar y volver a cargar {#clear-and-reload}

`/clear` y **Borrar mensajes anteriores** están disponibles solo en los chats de Shell y Notes. Tras la confirmación, borran el historial mostrado del registro. No deshacen los comandos que ya se ejecutaron.

Los chats de agentes de IA no ofrecen estas acciones. Usa la recarga para leer el historial nativo disponible, o bifurca o haz un traspaso a una continuación cuando se admita. Volver a cargar el historial no restaura con exactitud las filas heredadas o exclusivas de Garcon, y ocultar el historial no es una forma de hacer que un modelo olvide.

Tras un resultado incierto, inspecciona el estado y el historial antes de reenviar una mutación. Reintentar con el mismo texto puede ejecutar la operación dos veces.
