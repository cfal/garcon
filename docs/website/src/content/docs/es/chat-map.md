---
title: "Mapa de chats"
description: "Traza bifurcaciones y traspasos en el Mapa de chats y encuentra chats hijos delegados con filtros de la barra lateral."
---

El Mapa de chats muestra cómo están relacionadas las conversaciones. Responde a “¿de dónde salió este trabajo?” sin exigirte reconstruir una secuencia de pestañas o marcas de tiempo.

[![Revisión de lanzamiento con informes de agentes y el Mapa de chats junto a chats anidados en la barra lateral](../../../../../../screenshots/readme-agent-coordination-dark.png)](/screenshots/readme-agent-coordination-dark.png)

## Abrir y navegar {#open-and-navigate}

Abre **Mapa de chats** desde el menú para añadir vistas de una ventana del espacio de trabajo. Busca un chat, expande sus descendientes y selecciona una entrada para abrir la conversación. Usa los controles de expandir y contraer para centrarte en un frente de trabajo dentro de un espacio de trabajo grande.

Cada conexión sigue una bifurcación o un traspaso de vuelta hasta su chat de origen registrado. Para encontrar solo las bifurcaciones y los traspasos inmediatos de un chat, usa `source:<chat-id>` en la [búsqueda de la barra lateral](/es/search/).

## Crear un linaje significativo {#create-meaningful-lineage}

Bifurca un chat para explorar una alternativa o usa un traspaso para continuar con el contexto preparado. Cualquiera de las dos acciones crea una conexión en el Mapa de chats. Ninguna de las dos asigna un chat principal de delegación por defecto.

Para el trabajo delegado, usa el anidamiento en la barra lateral o el filtro `parent:<chat-id>`. Un inicio por CLI con `--parent` o un `start_child_chat` de [Garcon Script](/es/agent-commands/#delegated-work) nuevo asigna un chat principal sin crear una conexión en el mapa. Cambiar el chat principal con `set-parent` deja el mapa sin cambios.

Un lanzamiento de script con `start_child_chat(..., copy_history=True)` registra ambas relaciones. La barra lateral muestra el chat principal de la delegación y el Mapa de chats muestra una bifurcación del chat cuyo historial se copió.

## Contexto ausente o archivado {#missing-or-archived-context}

Los borradores quedan excluidos. Si el origen registrado no está disponible, el mapa puede mostrar un origen ausente en su lugar. Prueba con la [búsqueda](/es/search/) para localizar una conversación archivada. Un origen eliminado no se puede volver a abrir.

Usa un [Lienzo](/es/canvases/) para dibujar tus propias conexiones sin cambiar el historial de bifurcaciones o traspasos.
