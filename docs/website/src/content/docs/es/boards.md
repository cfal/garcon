---
title: "Tableros de chats"
description: "Crea tableros de chats basados en etiquetas, configura columnas de coincidencia y mueve conversaciones a través de un flujo de trabajo visible en Garcon."
---

Los tableros de chats convierten las etiquetas de los chats en una vista de flujo de trabajo. A diferencia del lienzo, la ubicación se deriva de los metadatos. A diferencia de los tickets, las tarjetas son conversaciones y no registros de trabajo independientes.

[![Chats en columnas Planificados, En desarrollo, En revisión y Verificados](../../../../../../screenshots/readme-chat-board-light.png)](/screenshots/readme-chat-board-light.png)

## Configurar columnas {#configure-columns}

Abre **Tablero de chats** desde el menú para añadir vistas de una ventana del espacio de trabajo. Crea un tablero y añade columnas con nombre. Cada columna coincide con todas o con cualquiera de sus etiquetas configuradas.

Un tablero sencillo puede usar etiquetas `backlog`, `implement`, `review` y `done`. Mantén las reglas de las columnas suficientemente distintas para que quien lo lea entienda por qué aparece un chat. Los límites actuales son 50 tableros y 20 columnas por tablero.

## Mover un chat {#move-a-chat}

Mover un chat invoca una transición de etiquetas. Revisa la transición antes de confirmarla, especialmente cuando una columna coincide con varias etiquetas. Garcon quita las etiquetas pertinentes de la columna de origen y aplica la selección de destino conservando las etiquetas ajenas.

Elige **Ninguno** como destino para quitar las etiquetas de la columna de origen sin aplicar las etiquetas de una columna nueva. Esto resulta útil cuando una conversación ya no pertenece a ese flujo de trabajo.

Mover un chat no inicia un turno nuevo, no detiene a un agente activo, no cambia su ejecutor ni asigna un ticket. Las etiquetas describen el estado del flujo de trabajo; no son un bloqueo de ejecución.

## Mantener el tablero útil {#keep-the-board-useful}

Pon nombre a los chats según el trabajo que representan, no solo según el agente elegido. Archiva las conversaciones completadas cuando ya no necesiten atención activa. Si una tarjeta aparece de forma inesperada, inspecciona sus etiquetas y la regla de todas/cualquiera de la columna antes de cambiar la definición del tablero.

Usa [tickets](/es/tickets/) cuando el trabajo deba existir antes de que empiece un chat, necesite asignación o dependencias, o deba conservar el historial tras eliminar el chat. Usa [Lienzo](/es/canvases/) para un plan ordenado manualmente.
