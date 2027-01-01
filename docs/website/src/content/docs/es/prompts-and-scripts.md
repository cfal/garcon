---
title: "Prompts y scripts"
description: "Inserta texto reutilizable, ejecuta scripts de Python y elige qué reciben los chats nuevos automáticamente."
---

Usa una sola biblioteca para texto que quieras pegar y scripts de Python que quieras que ejecute un agente. Abre **Más acciones > Prompts y scripts**. Busca en todo o filtra por **Prompts**, **Scripts** o **Automático**.

## Crea una entrada {#create-an-entry}

Elige **Nuevo > Prompt** o **Nuevo > Script**. Ponle un título y escribe el texto o el código Python. **Importar** lee un archivo `.py`, `.md` o `.txt`; **Exportar** lo descarga. Revisa el código importado antes de guardarlo.

Un **Alias** es opcional. Es el nombre corto que se usa con `/s`, `;;` y el botón de tijeras. Los alias son únicos en toda la biblioteca. Una entrada sin alias siempre se puede encontrar por su título. Si borras el alias de un script integrado, seguirá vacío tras reiniciar o actualizar Garcon.

Usa **Editar NOMBRE** para cambiar una entrada y **Eliminar NOMBRE** para quitarla de la biblioteca. **Restaurar integrados** permite recuperar una entrada integrada eliminada o revertir cambios de título o código. Cambiar un alias no detiene las actualizaciones integradas.

## Inserta a mano {#insert-by-hand}

Escribe `/s alias` con cualquier capitalización, o abre **Añadir al mensaje** con `;;` o el botón de tijeras. El alias debe coincidir exactamente; no se adivinan títulos ni prefijos. Si ningún alias coincide, el selector se abre con tu texto como búsqueda. La búsqueda también encuentra títulos y descripciones.

Un prompt se convierte en texto editable en el borrador. Revisa el texto expandido antes de enviarlo. El script aparece encima del borrador y se añade a la selección del chat al enviar el mensaje. Las entradas sin alias se ofrecen por título. Los scripts no se ofrecen en prompts programados ni en Shell, donde **Añadir un prompt** solo inserta texto.

`{{arguments}}` se rellena con tu entrada o el valor predeterminado guardado. Las palabras después de un alias se conservan. Un prompt elegido a mano funciona en cualquier chat, independientemente de sus ajustes automáticos de proyecto, agente o etiquetas.

## Usa entradas automáticamente {#use-entries-automatically}

Activa **Activar automáticamente en chats nuevos** en los ajustes de una entrada. Elige dónde se aplica: todos los proyectos o carpetas y ejecutores seleccionados, con filtros opcionales de agente y etiquetas. Estos ajustes solo afectan al uso automático, nunca a la inserción manual.

Los chats nuevos reciben las entradas automáticas en el orden de la biblioteca. Abre **Prompts y scripts de este chat** para revisar o cambiar la selección de un chat en curso. Los cambios se aplican con el siguiente mensaje, incluidos los mensajes en cola y dirigidos. La transcripción marca la entrega como **Enviado al agente**; las filas anteriores no se reescriben. Quita una entrada del chat para detener futuras entregas sin eliminarla de la biblioteca.

## Variables de texto {#text-variables}

| Variable | Significado |
| --- | --- |
| `{{arguments}}` | Tus argumentos o el valor predeterminado guardado |
| `{{project_path}}` | La ruta del proyecto del chat de destino |
| `{{chat_id}}` | El ID del chat de destino |
| `{{current_date}}` | Fecha UTC, `YYYY-MM-DD` |
| `{{current_date_local}}` | Fecha local del controlador, `YYYY-MM-DD` |

La inserción expande el texto una vez. El texto que parece una variable dentro de los argumentos queda literal. `{{current_time}}` no está disponible. Un prompt programado se expande al insertarlo y guarda el resultado, no una referencia activa; el ID del chat y la fecha siguen activos hasta cada envío. Cambia el atajo `;;` en **Configuración > Aplicación > Comportamiento** si interfiere con tu texto habitual.

## Scripts de Python {#python-scripts}

Un script puede exponer distintos grupos de instrucciones y funciones. Usa **Grupos** para inspeccionarlos antes de guardar y elige el grupo adecuado para cada chat. Los grupos no conceden permisos por sí solos. Consulta la [guía de scripts de Python](https://github.com/cfal/garcon/blob/main/docs/garcon-script-preambles.md) y las [reglas de Script](/es/permissions/#script-rules).

Garcon incluye estos scripts, desactivados de forma predeterminada:

| Script | Alias | Propósito |
| --- | --- | --- |
| `All calls` | — | Mostrar las llamadas permitidas para este chat y sus reglas de Script actuales. Siempre solo manual. |
| `garcon-captain` | `captain` | Buscar, inspeccionar, organizar y coordinar chats. |
| `garcon-agent` | `agent` | Iniciar, reanudar y supervisar chats independientes. |
| `garcon-task` | `task` | Delegar y supervisar chats secundarios directos. |
| `garcon-message` | `message` | Enviar mensajes entre chats. |
| `garcon-schedule` | `schedule` | Programar prompts para el chat actual. |
| `garcon-ticket` | `ticket` | Consultar y cambiar tickets duraderos. |
| `garcon-amp` | `amp` | Consultar a Oracle, Finder, Librarian y Reporter en chats secundarios separados. |
| `garcon-manager` | `manager` | Dirigir un equipo de chats secundarios persistentes. |
| `garcon-workflow` | `workflow` | Escribir, guardar e iniciar flujos de trabajo. |

Las entradas integradas siguen la versión instalada. Un alias integrado solo aparece si otra entrada no lo usa ya; en ese caso, la entrada no tiene alias y se encuentra por su título. Garcon nunca renombra una entrada del usuario para resolver un conflicto.

## Límites y seguridad {#limits-and-safety}

El texto y los argumentos están limitados a 32.000 caracteres cada uno; el texto automático combinado está limitado a 64.000. La biblioteca admite 200 entradas, con un máximo de 100 automáticas. Un chat puede recibir hasta 100 entradas. El texto con el separador reservado de contexto de archivo se puede pegar, pero no puede ser automático ni asignarse a un chat.

Revisa el código Python y evita guardar secretos en texto compartido. La inserción y el texto automático no escapan comandos de shell ni comprueban su seguridad.
