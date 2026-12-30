---
title: "Referencia de comandos con barra"
description: "Consulta los comandos con barra integrados de Garcon para contexto, bifurcaciones, programación, cambio de nombre, orden, etiquetas, redirección e inserción de fragmentos."
---

Los comandos con barra del editor de mensajes los gestiona Garcon o la integración seleccionada. Son distintos de los bloques de [Garcon Script](/es/garcon-script/) y de la CLI externa.

## Referencia de comandos integrados {#built-in-reference}

| Comando | Efecto |
| --- | --- |
| `/clear` | Solo Shell y Notes: confirmar la eliminación del historial mostrado del registro sin deshacer los comandos ejecutados |
| `/compact [instructions]` | Solicitar la compactación nativa donde se admita |
| `/fork` | Bifurcar la conversación usando la capacidad disponible de la integración |
| `/handoff <prompt>` | Continuar en un chat nuevo con contexto compactado preparado |
| `/in <duration> <prompt>` | Programar un prompt en el chat establecido actual |
| `/rename <title>` | Cambiar el nombre de este chat |
| `/move top` o `/move bottom` | Reposicionar dentro de su sección en el orden Manual |
| `/tag add <tag>...` o `/tag rm <tag>...` | Añadir o quitar una o más etiquetas de chat separadas por espacios |
| `/steer <guidance>` | Redirigir el turno activo donde se admita |
| `/st <guidance>` | Alias de `/steer` |
| `/snippet <short-name> [arguments]` o `/s <short-name> [arguments]` | Expandir un fragmento guardado con nombre dentro del editor de mensajes |

El menú tiene en cuenta las capacidades y el modo. También muestra los comandos de agente descubiertos y las skills. Un nombre integrado coincidente tiene prioridad sobre el descubrimiento; la presencia en el menú por sí sola no demuestra que cada entorno de ejecución admita su operación.

## Compactación y traspaso {#compaction-and-handoff}

Comprueba en la integración seleccionada si hay compatibilidad con la compactación nativa. Si no está disponible, usa un traspaso para continuar con menos contexto.

Usa el traspaso para preparar una continuación acotada al cambiar de sesión. Ni la compactación ni el traspaso copian los archivos del proyecto. Cambiar el ejecutor desde el editor de mensajes usa el flujo explícito de destino en los [traspasos](/es/executors/handoffs/).

## Temporización y entrada literal {#timing-and-literal-input}

`/in` admite unidades ordenadas `d`, `h` y `m`, desde un minuto hasta 365 días, y requiere un chat establecido. El editor de programación gestiona el trabajo recurrente y los controles de pausa y reanudación.

En los chats guardados de Shell y Notes, el editor de mensajes reconoce `/rename <title>`, `/move top|bottom`, `/tag add|rm <tags>`, `/in <duration> <text>`, `/fork` sin más texto y `/clear` con confirmación. Empieza en la columna cero y en minúsculas. Separa el nombre de los argumentos con espacios en blanco ASCII. Tras `/fork` y `/clear` solo se permite espacio en blanco al final.

Los espacios en blanco iniciales omiten las acciones del editor de mensajes. Otras formas como `/fork text`, `/compact` y `/steer` pasan como entrada. Shell gestiona `/md ` y `/markdown ` como prefijos de formato de stdout. Consulta [Entrada de Shell](/es/shell/#literal-input).

**`/in` guarda una entrada única que puede ejecutarse sin supervisión.** En todos los modos de chat, omite el envío si el chat está ocupado, tiene entrada pendiente o tiene la cola en pausa. Revisa los [comandos y notas diferidos](/es/schedules/#delayed-shell-commands-and-notes) antes de programar.

Para una explicación completa de la diferencia entre cola, redirección y detener, consulta [control del turno en vivo](/es/queues-and-steering/).
