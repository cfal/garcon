---
title: "Preámbulos"
description: "Aplica instrucciones reutilizables por proyecto, ejecutor, agente o etiqueta, y elige los preámbulos integrados de Script y de comandos heredados que incluye Garcon."
---

Los preámbulos son instrucciones reutilizables que se aplican en momentos concretos de la conversación. Úsalos para convenciones del proyecto, criterios de revisión o protocolos de comandos del controlador en lugar de pegar la misma configuración en cada tarea.

## Crear y definir el ámbito {#create-and-scope}

Abre **Preámbulos** desde el menú Más acciones de la barra lateral. Elige **Nuevo > Markdown** para texto o **Nuevo > Python** para un script. Escribe el título y las instrucciones en el editor. En **Configuración**, elige el ámbito y activa el uso automático en chats nuevos para ver los filtros de agentes y etiquetas. Las reglas de ruta incluyen un ejecutor, porque el mismo nombre de directorio en equipos distintos no es el mismo proyecto.

Los filtros de agente y de etiqueta restringen los valores predeterminados automáticos. Las selecciones manuales siguen respetando el ámbito de proyecto y ejecutor. Incluye directorios anidados solo cuando la regla deba cubrirlos. Reordena las entradas cuando el orden de las instrucciones importe. Mantén cada preámbulo centrado para que quien lo lea entienda su efecto antes de seleccionarlo.

## Seleccionar instrucciones {#select-instructions}

Los chats nuevos resuelven los valores predeterminados elegibles según su ejecutor, proyecto, agente y etiquetas. Para elegir en su lugar, abre el selector de preámbulos en **Nuevo chat**, añade las entradas en el orden que quieras y elige **Aplicar**. Para un chat existente, elige **Más acciones > Configurar preámbulos**, edita la selección ordenada y guarda. El cambio se aplica al siguiente mensaje, incluso si lo envías con Ctrl+Enter. Las entradas ausentes o fuera del ámbito siguen visibles como no disponibles en lugar de convertirse silenciosamente en otro preámbulo.

Escribe `/s amp` para añadir **Script: garcon-amp** al borrador. Añade más scripts en el orden que quieras. Se incorporan al chat al enviar el mensaje, ponerlo en cola o dirigir el turno en curso. Quita un preámbulo activo en **Este chat** para cambiar la selección de inmediato.

Los preámbulos se aplican en casos como un chat nuevo, una bifurcación, una continuación, un cambio de agente y un cambio explícito de selección. Los preámbulos no se anteponen a ciegas a cada mensaje, y editar un preámbulo no reescribe las filas históricas de la transcripción.

Los inicios por CLI aceptan selecciones repetidas con `--preamble <uuid>` o `--no-preamble`. Omitirlo usa los valores predeterminados. Los chats iniciados por CLI no heredan la selección de preámbulos de su chat principal.

## Preámbulos incluidos {#shipped-preambles}

Garcon instala con el servidor preámbulos de Python centrados en tareas concretas. Están desactivados por defecto, así que selecciona uno explícitamente para un chat o actívalo como valor predeterminado automático:

| Preámbulo | Propósito |
| --- | --- |
| `Script: all calls` | Muestra las llamadas permitidas para este chat y sus reglas de Script actuales. Esta entrada es siempre de solo uso manual. |
| `Script: garcon-captain` | Buscar, inspeccionar, organizar y coordinar chats. |
| `Script: garcon-agent` | Iniciar, reanudar y supervisar chats independientes. |
| `Script: garcon-task` | Delegar y supervisar chats hijos directos. |
| `Script: garcon-message` | Enviar mensajes entre chats. |
| `Script: garcon-schedule` | Programar prompts para el chat actual. |
| `Script: garcon-ticket` | Consultar y cambiar tickets duraderos. |
| `Script: garcon-amp` | Consultar a Oracle, Finder, Librarian y Reporter en chats hijos separados. |
| `Script: garcon-manager` | Dirigir un equipo de chats hijos persistentes con etiquetas y perfiles. |
| `Script: garcon-workflow` | Escribir, guardar e iniciar flujos de trabajo, gestionar preguntas y revisar resultados. |

Las entradas incluidas tienen la marca **Integrado** y siguen la versión instalada de Garcon. Editar el título, el nombre de fragmento, el texto o el código fuente de Python convierte la entrada en tu propia copia bajo el mismo ID; volver a guardar el título, el nombre de fragmento y el código fuente originales la convierte de nuevo en integrada. Usa **Restaurar preámbulos integrados** al final de la lista para restaurar las entradas eliminadas o reemplazar el título, el nombre de fragmento y el código fuente editados. Las entradas eliminadas vuelven desactivadas con su ámbito original. Las entradas editadas conservan sus demás ajustes. Restaurar nunca cambia la selección guardada de un chat, por lo que un ID eliminado vuelve a ser utilizable al restaurarse.

Prefiere estos preámbulos para las solicitudes nuevas de los asistentes. Los preámbulos de texto `Garcon:` más antiguos para identidad, mensajes, agentes delegados, programaciones, tickets y Captain siguen disponibles para las integraciones XML existentes. Los comandos XML y las llamadas de Python usan las mismas [reglas de Script](/es/permissions/#script-rules).

Para compartir tus funciones, elige **Nuevo > Importar .py**. Garcon comprueba el script mientras lo editas. Revisa el código y abre **Vista previa de grupos** para ver las instrucciones y funciones de cada rol antes de guardar. Selecciona el grupo previsto para cada chat. Un grupo no concede ningún permiso. Consulta la [guía de preámbulos de Python](https://github.com/cfal/garcon/blob/main/docs/garcon-script-preambles.md).

## Variables y límites {#variables-and-limits}

Las variables de ejecución incluyen `{{chat_id}}`, `{{current_date}}` y `{{current_date_local}}`. Las fechas usan `YYYY-MM-DD`; la fecha local significa la zona horaria del controlador. La entrada en cola conserva su marca de tiempo de entrada en lugar de reescribirse cuando finalmente se ejecuta.

Un preámbulo está limitado a 32 000 caracteres y una aplicación combinada a 64 000. Evita secretos en las instrucciones de aplicación global. Un nombre corto de fragmento opcional te permite insertar un preámbulo como texto editable; consulta [fragmentos](/es/snippets/).
