---
title: "Lienzo de chats"
description: "Ordena chats, cajas con nombre y conexiones etiquetadas en lienzos guardados, con independencia del linaje automático y de la ejecución de agentes."
---

El lienzo es una vista que guarda la distribución de los chats y los mantiene actualizados. Úsalo para agrupar trabajo de investigación, implementación, revisión y publicación sin cambiar los chats en sí.

[![Lienzo con chats agrupados en Descubrimiento, Implementación y Validación](../../../../../../screenshots/readme-chat-canvas-dark.png)](/screenshots/readme-chat-canvas-dark.png)

## Crear un lienzo {#build-a-canvas}

1. Abre **Lienzo** desde el menú para añadir vistas de una ventana del espacio de trabajo.
2. Crea un lienzo con nombre o selecciona uno existente.
3. Añade chats y ordena sus tarjetas.
4. Añade cajas con nombre para los frentes de trabajo o las fases.
5. Conecta elementos relacionados y etiqueta las conexiones cuando la relación necesite explicación.

Usa los controles Ajustar lienzo y de zoom para desplazarte. Busca dentro del lienzo para localizar un chat. La vista de Lista ofrece una forma más compacta de recorrer el mismo trabajo agrupado, especialmente en móvil.

[![Chats de Descubrimiento en la vista de Lista del lienzo en móvil](../../../../../../screenshots/readme-mobile-canvas-light.png)](/screenshots/readme-mobile-canvas-light.png)

## Mantener clara la distinción {#keep-the-distinction-clear}

Las posiciones, las cajas y las conexiones del lienzo son datos de organización, no un grafo de ejecución. Conectar dos chats no envía un mensaje, no inicia un agente ni hace que uno espere a otro. Usa [skills y comandos](/es/skills/) para la coordinación real.

Del mismo modo, agrupar un chat en una caja de Implementación no asigna un ticket ni cambia una columna del tablero de chats. Esas vistas tienen su propio estado explícito.

## Guardar y recuperar {#save-and-recover}

Las ediciones del lienzo se guardan como un documento versionado. Comprueba el estado guardado antes de cerrar tras un problema de conectividad. Si otro navegador cambia el mismo lienzo, resuelve el conflicto en lugar de asumir que tu distribución más antigua sobrescribió la más reciente.

Cambia el nombre para mayor claridad o guarda una copia cuando hagas una vista distinta del mismo proyecto. Quitar una tarjeta de chat de un lienzo quita su ubicación, no el chat subyacente. Eliminar un lienzo no significa que sus agentes se hayan detenido.

Usa [Mapa de chats](/es/chat-map/) para el linaje automático y [Tableros de chats](/es/boards/) para el flujo basado en etiquetas. Complementan al lienzo en lugar de sustituirlo.
