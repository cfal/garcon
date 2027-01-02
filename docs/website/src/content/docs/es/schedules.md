---
title: "Prompts programados"
description: "Programa prompts de agente únicos o recurrentes, elige destinos de ejecución, expande prompts y controla los envíos futuros con pausa y reanudación."
---

Los prompts programados conservan la configuración de ejecución futura en el controlador. Pueden continuar un chat existente o crear un chat nuevo con un ejecutor, un directorio y una selección de modelo guardados.

## Crear una programación {#create-a-schedule}

Abre **Más acciones > Prompts programados**. Elige el destino, el prompt, la temporización única o recurrente y qué hacer si un chat existente está ocupado. Verifica el ejecutor mostrado en el formulario y en la lista antes de guardar. Al guardar, el editor sigue abierto. Usa la flecha para volver a la lista o abre **Ejecuciones** para consultar el historial del prompt.

En la lista de programaciones, haz clic en **Nombre**, **Destino**, **Próxima ejecución**, **Última ejecución** o **Activas** para ordenar (un tercer clic vuelve al orden guardado). Ordenar nunca cambia el orden guardado; reordenar no está disponible mientras esté ordenada. **Última ejecución** muestra horas relativas como «hace 3 horas».

Para un prompt diferido en un chat establecido, usa:

```text
/in 30m Check the build result and summarize any failures.
```

Las duraciones usan días, horas y minutos ordenados, como `1d2h30m`, sin espacios. Los retrasos únicos van desde un minuto hasta 365 días. La recurrencia creada por un agente admite desde un minuto hasta 3650 días. Las horas explícitas requieren valores con zona horaria; las horas de finalización de las recurrencias son inclusivas.

Si el chat está ocupado, tiene entrada pendiente o tiene la cola en pausa, **Esperar** guarda la entrada para más tarde y **Omitir** descarta esa ocurrencia. El editor usa **Esperar** de forma predeterminada para programaciones nuevas dirigidas a un chat existente. Pausar una programación deja en su sitio la entrada ya encolada.

**`/in` siempre omite el envío** en todos los modos de chat cuando el chat está ocupado, tiene entrada pendiente o la cola está en pausa. Usa el editor y elige **Esperar** si quieres que el prompt espere.

## Comandos de Shell y notas diferidos {#delayed-shell-commands-and-notes}

**En un chat de Shell guardado, `/in` deja un comando pendiente de ejecución sin supervisión.** Revísalo en **Más acciones > Prompts programados** y pásalo a pausa antes del envío si ya no quieres que se ejecute. En Notes, la entrada diferida crea una nota.

- La hora solicitada se redondea hacia arriba al minuto. Garcon consume un separador de espacios en blanco después de la duración, contando CRLF como uno solo, y conserva los espacios en blanco restantes del contenido.
- En el momento del envío se expanden las plantillas y Shell usa el directorio de trabajo confirmado en ese momento del chat. Se permiten rutas absolutas y prefijos `/md`. Garcon no vuelve a analizar el contenido en busca de acciones del editor de mensajes. Por ejemplo, `/in 5m /clear` pasa `/clear` al shell como comando.
- El propietario y el modo guardados deben seguir coincidiendo. Vuelve a crear la programación para dirigirla a un modo diferente. Editar la programación existente conserva la captura original.
- Las ejecuciones únicas perdidas, omitidas o fallidas nunca se reintentan. Solo la entrada enviada entra en el historial nativo, sin el envoltorio `/in`.

## Nombres, títulos y prompts {#names-titles-and-prompts}

Un nombre de tarea opcional etiqueta únicamente la lista. Para las tareas de chat nuevo, **Establecer un título de chat personalizado** admite `{{chat_id}}`, `{{current_date}}` y `{{current_date_local}}`. Las programaciones de chat existente no cambian el nombre de su destino.

Inserta prompts en el editor de programación para que los tokens de fecha y de ID de chat se resuelvan en el momento del envío. Los argumentos y la ruta del proyecto se expanden en la inserción; los cambios posteriores de prompts no reescriben la tarea guardada. Las fechas UTC y locales del controlador provienen del mismo instante de envío, no del reloj del navegador ni del ejecutor.

## Pausa y reanudación {#pause-and-resume}

En un chat, abre **Tareas programadas** en la bandeja del editor de mensajes para encontrar, gestionar o añadir una tarea para ese chat. El contador muestra las tareas activadas. Las tareas en pausa también aparecen en el selector.

Un prompt de chat único creado por un flujo de trabajo se puede eliminar o pausar permanentemente. No puedes editarlo ni reanudarlo después de pausarlo.

Usa el interruptor junto a un prompt programado. La configuración, la posición y el estado en pausa sobreviven a los reinicios del controlador. El historial cubre únicamente los últimos 200 resultados de envío en todo el espacio de trabajo desde que se inició el controlador. Poner la programación en pausa impide los envíos futuros, pero no detiene el trabajo ya asignado, iniciado o en cola. El interruptor sigue disponible mientras un ejecutor esté sin conexión.

Al reanudar, una tarea recurrente usa el primer horario futuro en su frecuencia original. Las ocurrencias en pausa se omiten sin ejecuciones de recuperación. Una tarea única en pausa cuya hora ya pasó necesita una hora futura; una tarea recurrente caducada necesita una fecha de fin actualizada. Editar una tarea en pausa la mantiene en pausa.

## Programaciones de flujos de trabajo {#workflow-schedules}

Los prompts temporizados están en Prompts programados. Configurar una programación para un [flujo de trabajo guardado](/es/workflows/) desde el cuadro de diálogo de Flujos de trabajo está aplazado. Una programación publicada de flujo de trabajo que ya existe sigue fijada a la revisión que aprobó. Los horarios perdidos se omiten. La CLI puede listar estas programaciones y mostrar su historial. La inscripción y la reactivación requieren aprobación en el navegador.

Un guardado posterior no reemplaza al guardado fijado. Una programación muestra **Usa un guardado anterior** con **Revisar y actualizar** en Prompts programados y bajo su flujo de trabajo en Flujos de trabajo cuando el guardado fijado está por detrás del último. Revisar muestra los cambios del código fuente, las entradas actuales y propuestas, el destino y el límite de lanzamientos, y requiere una vista previa nueva. El ID de la programación, el nombre, el estado de activación, la frecuencia, el final y las activaciones restantes permanecen fijos. No se conceden activaciones adicionales. Cancelar deja la fijación original intacta. Las programaciones agotadas se pueden eliminar, pero no reactivar. Para cambiar la frecuencia, el final, el nombre o el cupo de activaciones, pausa o elimina la programación antigua.

## Inspeccionar ejecuciones {#inspect-runs}

```sh
garcon-cli schedule list --json
garcon-cli schedule history --limit 50 --json
```

Un lanzamiento correcto de flujo de trabajo registra `started-workflow` y un `workflowRunId`. Abre esa ejecución desde la barra lateral para comprobar su resultado.

Usa el historial de ejecuciones para distinguir los intentos iniciados, omitidos y fallidos. Los chats ausentes, los ejecutores no disponibles, los modelos no válidos o las asignaciones de proveedores revocadas requieren reparación, no un retorno automático a Local. Las ejecuciones perdidas durante el tiempo de inactividad del controlador no se reproducen como una acumulación sin límite.

Revisa los valores de las plantillas antes de programar un comando de Shell. La expansión no entrecomilla los valores para el shell.
