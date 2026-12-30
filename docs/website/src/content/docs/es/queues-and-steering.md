---
title: "Colas, redirección y Detener"
description: "Encola y reordena seguimientos, redirige agentes compatibles, pausa el envío y entiende las interrupciones o los resultados de turno inciertos."
---

Encolar, redirigir y detener resuelven problemas distintos. Elige el control según la instrucción deba afectar al siguiente turno o al turno que ya está en curso.

## Encolar un seguimiento {#queue-a-follow-up}

Envía otra instrucción mientras el agente está ocupado para conservarla para un turno posterior. La cola muestra las entradas pendientes y controles para editarlas, eliminarlas y reordenarlas. Mantén las dependencias en orden: una instrucción de pruebas debe ir después del cambio que prueba.

Si un turno empieza en otra pestaña justo cuando envías un mensaje, Garcon encola el mensaje y sus archivos adjuntos. Si Garcon te pide volver a seleccionar un modo de permisos, elige el modo antes de volver a enviar. Si la cola también rechaza el mensaje, Garcon restaura el borrador salvo que ya lo hayas editado. Si envías un comando con barra, cambias de agente, eliges otro modelo para el mensaje o envías mientras se están guardando los ajustes, una respuesta de ocupado restaura el borrador en su lugar.

Pausa la cola cuando quieras inspeccionar el resultado actual antes de que empiece ningún seguimiento. Reanudar permite que continúe el trabajo pendiente; no es una solicitud de volver a ejecutar el turno completado.

Los controles de la cola muestran por qué se pausó el envío, incluidos la pausa manual, el fallo del turno y la finalización incierta. Resuelve la condición indicada en lugar de hacer clic repetidamente en Enviar. Es posible que una entrada con un resultado incierto ya haya llegado al ejecutor.

## Redirigir el trabajo activo {#steer-active-work}

Cuando se admita, usa el control de redirección o `/steer <guidance>` (`/st` es un alias) para guiar el turno activo. Por ejemplo:

```text
/steer Keep the patch limited to the parser. Do not update generated bindings.
```

La redirección depende de las capacidades de la integración y no equivale a un prompt duradero para el siguiente turno. Si la integración no puede redirigir, usa la cola o detén y envía una instrucción nueva. La vía de redirección puede no aceptar archivos adjuntos ni otras funciones de entrada.

## Interrumpir o detener {#interrupt-or-stop}

Usa interrumpir y enviar cuando sea intencional sustituir la tarea activa por una instrucción en cola. Usa Detener para solicitar que se detenga el trabajo activo. Inspecciona después el estado conservado de la cola; detener no significa que cada instrucción pendiente se haya eliminado.

Ninguna de las dos operaciones revierte las ediciones de archivos, los commits de Git, las llamadas de red ni otros efectos secundarios ya realizados. Revisa el estado real del repositorio antes de reiniciar el trabajo.

## Desconexiones y reinicios {#disconnects-and-restarts}

El reinicio del controlador borra las entradas en cola y las aprobaciones pendientes. Revisa la transcripción y el ejecutor antes de volver a enviar trabajo. Usa los [prompts programados](/es/schedules/) para la configuración futura persistida, reconociendo que las ejecuciones perdidas o inciertas no se reproducen a ciegas.

Cuando un ejecutor remoto se desconecta, su trabajo no se traslada a Local. Inspecciona el equipo y la transcripción tras la reconexión. Un resultado desconocido es un motivo para investigar, no un permiso automático para repetir un comando.
