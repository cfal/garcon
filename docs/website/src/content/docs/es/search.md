---
title: "Buscar chats"
description: "Abre un chat o una ejecución de flujo de trabajo desde la búsqueda, restringe la barra lateral con filtros de metadatos y busca en las transcripciones lo que realmente se dijo."
---

Usa la búsqueda para abrir un chat o una ejecución de flujo de trabajo, los filtros de chat para restringir la barra lateral y la búsqueda en transcripciones para encontrar lo que realmente se dijo. Los filtros y la búsqueda en transcripciones son operaciones separadas con entradas y requisitos de almacenamiento distintos.

## Abrir un chat o una ejecución desde la búsqueda {#open-a-chat-or-run-from-search}

Selecciona el botón de búsqueda en la parte superior de la barra lateral, o pulsa Primary+S mientras hay un chat activo. Al escribir, la lista de resultados muestra juntos los chats que coinciden y las [ejecuciones de flujos de trabajo](/es/workflows/#runs-in-the-sidebar). Selecciona un resultado, o pulsa Enter en la fila resaltada, para abrir ese chat o esa ejecución en el panel principal. La consulta restringe entonces la barra lateral hasta que la borres. Las teclas de flecha arriba y abajo mueven el resaltado. Esc cierra la búsqueda y descarta la consulta escrita, y la barra lateral conserva su filtro actual.

El menú permite ordenar los resultados por **Mejor coincidencia**, **Actividad reciente** o **Fecha de creación**. Con la [búsqueda en transcripciones](#enable-transcript-search) activada, un chat cuya transcripción coincide también aparece con un fragmento de la coincidencia y se abre en ese mensaje. Las búsquedas guardadas marcadas con **Mostrar en el cuadro de búsqueda** aparecen como botones encima de los resultados.

## Filtrar la lista de chats {#filter-the-chat-list}

Una consulta restringe la barra lateral a los chats y ejecuciones que coinciden. Una búsqueda guardada aplica su consulta desde un botón en la barra lateral o desde su menú **Más acciones**, y seleccionar una etiqueta en una fila de chat la añade a la consulta actual. El banner encima de la lista muestra la consulta activa y su botón de cierre la borra.

Busca en títulos y metadatos. Entrecomilla los valores que contengan espacios y usa barras verticales para alternativas dentro de un operador:

```text
tag:review agent:claude|codex is:!archived
title:"release candidate"
parent:1785337200123456
project:api status:unread
```

Los operadores de metadatos compatibles incluyen `title:`, `tag:`, `agent:`, `model:`, `project:`, `id:`, `parent:`, `source:`, `status:active`, `status:unread` y los grupos de orden `is:`. `is:!archived` excluye los chats archivados. Los grupos de etiquetas repetidos combinan restricciones; una barra vertical dentro de un grupo ofrece alternativas.

Guarda los filtros útiles para el trabajo repetido en lugar de reconstruirlos. Los valores de operador no válidos deben corregirse, no darse por ignorados. `is:` acepta `pinned`, `normal` o `archived`, opcionalmente precedidos por `!` para excluir ese grupo.

Usa `created-before:`, `created-after:`, `updated-before:` y `updated-after:` para los límites temporales. Los valores aceptan una fecha de calendario (medianoche UTC) o una marca de tiempo completa con segundos y una zona horaria explícita:

```text
tag:review created-after:2026-10-01 updated-before:2026-10-20T12:00:00Z
```

Consulta la [referencia de búsqueda de la CLI](/es/cli-reference/#search-and-chat-history) para los modos de consulta por frase, palabra, literal y prefijo, el orden de resultados, la paginación y la lectura acotada de resultados.

## Encontrar ejecuciones de flujos de trabajo {#find-workflow-runs}

Las [ejecuciones de flujos de trabajo](/es/workflows/#runs-in-the-sidebar) comparten la lista y aceptan las mismas consultas. `workflow:` coincide con todas las ejecuciones, `workflow:release` coincide con las ejecuciones cuyo nombre contiene ese texto, `workflow:"Release notes"` coincide con las ejecuciones con ese nombre exacto y `workflow:id:<id>` coincide con un flujo de trabajo guardado por su identidad estable entre cambios de nombre y revisiones. Añade `is:archived` para incluir las ejecuciones archivadas.

`title:`, `project:`, `status:`, `is:`, `id:` y los filtros de tiempo también se aplican a las ejecuciones, y el texto simple coincide con una ejecución por su nombre y su ruta de proyecto. `parent:` coincide con los chats y las ejecuciones bajo un chat. `tag:`, `agent:`, `model:` y `source:` coinciden solo con chats. Las coincidencias en transcripciones pertenecen a chats, por lo que una ejecución aparece cuando coincide su propio resumen. **Ver ejecuciones** en Flujos de trabajo establece el filtro de la barra lateral en las ejecuciones de un flujo de trabajo guardado. Borra la búsqueda para restaurar la lista combinada.

## Activar la búsqueda en transcripciones {#enable-transcript-search}

Abre **Configuración > Servidor > General** y activa la búsqueda en transcripciones. Está desactivada por defecto. Indexar el contenido conservado puede llevar tiempo; comprueba el progreso y las entradas fallidas o no compatibles antes de concluir que falta una frase.

La búsqueda admite frases, coincidencia de palabras y consultas literales, con orden por relevancia o por tiempo. Los resultados apuntan a posiciones duraderas de la transcripción en lugar de limitarse a abrir un chat en el mensaje más reciente.

La búsqueda en transcripciones divide el texto en espacios y signos de puntuación, por lo que en chino y en japonés cada secuencia continua de caracteres cuenta como una palabra. Una búsqueda de tres o más caracteres encuentra las secuencias que empiezan por ella. Una búsqueda más corta o entrecomillada encuentra únicamente las secuencias que coinciden exactamente con ella.

Desactivar la búsqueda en transcripciones elimina su índice. Esto no borra los chats ni el historial nativo de los proveedores. Borrar o eliminar contenido de la transcripción también cambia lo que se puede encontrar en búsquedas futuras.

## Buscar desde la CLI {#search-from-the-cli}

Ejecuta contra la configuración del controlador prevista:

```sh
garcon-cli --runtime controller transcript-search enable
garcon-cli --runtime controller transcript-search status --json
garcon-cli --runtime controller search '"version bump"' --json
garcon-cli --runtime controller read <chat-id> <ordinal> -B 5 -A 5 --transcript-view-id <view-id>
```

Usa el ID de chat, el ordinal y el ID de vista de transcripción devueltos para leer contexto acotado. Los resultados de búsqueda conservados pueden informar de una cobertura incompleta o truncada. La ausencia en un índice incompleto no es prueba de que una operación nunca ocurriera.

Usa `parent:<id>` para los hijos delegados directos y `source:<id>` para las bifurcaciones y los traspasos directos mostrados en el [Mapa de chats](/es/chat-map/). Para los registros de trabajo duraderos, usa los [filtros de tickets](/es/tickets/) separados.
