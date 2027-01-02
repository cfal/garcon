---
title: "Fragmentos"
description: "Inserta fragmentos de texto reutilizables, ejecuta fragmentos de script de Python y elige qué reciben los chats nuevos automáticamente."
---

Usa una sola biblioteca para fragmentos de texto que quieras pegar y fragmentos de script de Python que quieras que ejecute un agente. Abre **Más acciones > Fragmentos**. Busca en todo o filtra por **Todos**, **Integrado**, **Texto**, **Scripts** o **Automático**.

## Crea una entrada {#create-an-entry}

Elige **Nuevo > Fragmento de texto** o **Nuevo > Fragmento de script**. Ponle un título y escribe el texto o el código Python. **Importar** lee un archivo `.py`, `.md` o `.txt`; **Exportar** lo descarga. Revisa el código importado antes de guardarlo.

Un **Alias** es opcional. Es el nombre corto usado con `/s`, `;;` y el botón de tijeras. Los alias son únicos en toda la biblioteca. Una entrada sin alias siempre se puede encontrar por su título. Si borras el alias de un fragmento de script integrado, queda vacío después de reiniciar y actualizar.

Haz clic en una fila o en **... > Editar** para editarla, y elige **Eliminar** para quitarla de la biblioteca. **Restaurar fragmentos integrados** permite revertir una eliminación o cambios de título o código de una entrada integrada. Cambiar un alias no detiene las actualizaciones integradas.

## Inserta a mano {#insert-by-hand}

Escribe `/s alias` con cualquier capitalización, o abre **Añadir al mensaje** con `;;` o el botón de tijeras. El alias debe coincidir exactamente; no se adivinan títulos ni prefijos. Si ningún alias coincide, el selector se abre con tu texto como búsqueda. La búsqueda también encuentra títulos y descripciones.

Un fragmento de texto se convierte en texto editable en el borrador. Revisa el texto expandido antes de enviarlo. Un fragmento de script aparece sobre el borrador y se une a la selección del chat al enviar el mensaje. Las entradas sin alias se ofrecen por título. Los fragmentos de script no se ofrecen en prompts programados ni en Shell, donde **Añadir un fragmento** solo inserta un fragmento de texto.

`{{arguments}}` se rellena con tu entrada o el valor predeterminado guardado. Las palabras después de un alias se conservan.

## Usa fragmentos automáticamente {#use-snippets-automatically}

Activa **Activar automáticamente en chats nuevos** en los ajustes de una entrada. Elige dónde se aplica: todos los proyectos o carpetas y ejecutores seleccionados, con filtros opcionales de agente y etiquetas. Estos ajustes solo afectan al uso automático, nunca a la inserción manual.

Los chats nuevos reciben fragmentos automáticos en el orden de la biblioteca. Abre **Fragmentos automáticos** para revisar o cambiar la selección de un chat en curso. Los cambios se aplican con el siguiente mensaje, incluidos los mensajes en cola y dirigidos. La transcripción marca la entrega como **Enviado al agente**; las filas anteriores no se reescriben. Quita un fragmento del chat para detener futuras entregas sin eliminarlo de la biblioteca.

Haz clic en el título de una columna para ordenar la lista: cada clic cambia la dirección y un tercer clic vuelve al orden de la biblioteca. Ordenar solo cambia la vista, nunca el orden guardado para chats nuevos; Mover no está disponible mientras esté ordenada. **Última modificación** muestra fechas relativas como «hace 5 días».

## Variables de texto {#text-variables}

| Variable | Significado |
| --- | --- |
| `{{arguments}}` | Tus argumentos o el valor predeterminado guardado |
| `{{project_path}}` | La ruta del proyecto del chat de destino |
| `{{chat_id}}` | El ID del chat de destino |
| `{{current_date}}` | Fecha UTC, `YYYY-MM-DD` |
| `{{current_date_local}}` | Fecha local del controlador, `YYYY-MM-DD` |

La inserción expande el texto una vez. El texto que parece una variable dentro de los argumentos queda literal. `{{current_time}}` no está disponible. Un prompt programado se expande al insertarlo y guarda el resultado, no una referencia activa; el ID del chat y la fecha siguen activos hasta cada envío. Cambia el atajo `;;` en **Configuración > Aplicación > Comportamiento** si interfiere con tu texto habitual.

## Fragmentos de script de Python {#python-script-snippets}

Un fragmento de script puede exponer distintos grupos de instrucciones y funciones. Usa **Grupos** para inspeccionarlos antes de guardar y elige el grupo adecuado para cada chat. Los grupos no conceden permisos por sí solos. Consulta la [guía de scripts de Python](https://github.com/cfal/garcon/blob/main/docs/garcon-script-preambles.md) y las [reglas de Script](/es/permissions/#script-rules).

Garcon incluye estos fragmentos de script, desactivados de forma predeterminada:

| Fragmento de script | Alias | Propósito |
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
| `garcon-snippets` | `snippets` | Escribir, comprobar y guardar fragmentos. |

Las entradas integradas siguen la versión instalada. Un alias integrado solo aparece si otra entrada no lo usa ya; en ese caso, la entrada no tiene alias y se encuentra por su título. Garcon nunca renombra una entrada del usuario para resolver un conflicto.

## Límites y seguridad {#limits-and-safety}

El texto y los argumentos están limitados a 32.000 caracteres cada uno; el texto automático combinado está limitado a 64.000. La biblioteca admite 200 entradas, con un máximo de 100 automáticas. Un chat puede recibir hasta 100 entradas. El texto con el separador reservado de contexto de archivo se puede pegar, pero no puede ser automático ni asignarse a un chat.

Revisa el código Python y evita guardar secretos en texto compartido. La inserción y el texto automático no escapan comandos de shell ni comprueban su seguridad.
