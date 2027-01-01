---
title: "Flujos de trabajo"
description: "Escribe un flujo de trabajo en Python, simula un escenario, establece valores predeterminados de ejecución e inicia, inspecciona y gestiona ejecuciones reales."
---

Abre **Flujos de trabajo** desde el menú **Más acciones → Flujos de trabajo** de la barra lateral o desde la barra de navegación móvil. Para añadir Flujos de trabajo a la barra de navegación móvil, actívalo en **Configuración > Aplicación > Apariencia > Barra de navegación móvil**. Un flujo de trabajo coordina chats, comandos de Shell y decisiones humanas. Edita el código fuente de Python para cambiar los pasos. Usa el grafo para inspeccionar una ejecución.

El cuadro de diálogo de Flujos de trabajo se puede maximizar y lista los flujos de trabajo guardados. **Nuevo** abre un borrador inicial en el editor. **Importar** guarda una copia de un archivo de flujo de trabajo en Flujos de trabajo, y el archivo original no cambia. Un flujo de trabajo se ejecuta desde su copia guardada.

Una sección **Borradores** lista los borradores conservados en este navegador. Abre uno para seguir editándolo, o duplícalo o elimínalo.

Cada flujo de trabajo guardado muestra su nombre, un enlace **Historial**, **Ver ejecuciones** y los botones **Editar** y **Ejecutar**. Su menú contiene **Duplicar**, **Valores predeterminados de ejecución** y **Eliminar flujo de trabajo**. **Duplicar** copia el código fuente y los valores predeterminados de ejecución, mientras que las programaciones y el historial de ejecuciones permanecen con el original. **Eliminar flujo de trabajo** quita el flujo de trabajo guardado y conserva las ejecuciones existentes.

Antes de eliminar un flujo de trabajo, pausa sus programaciones en **Prompts programados**, incluidas las que usan revisiones anteriores. Las programaciones pausadas no se pueden reanudar después de la eliminación.

## Probar una simulación {#try-a-simulation}

Usa [Garcon Script](/es/garcon-script/) para coordinar el trabajo durante una conversación. Usa un flujo de trabajo para repetir los mismos pasos y probar decisiones diferentes antes de iniciar una ejecución en vivo.

Elige **Nuevo**. El editor abre una plantilla inicial de Python con este programa.

```python
async def run(wf, inputs):
    draft = await wf.start_chat_blocking(
        "Draft a release note.", name="write", data={"topic": inputs["topic"]},
    )
    while True:
        verdict = await wf.ask(
            "Approve the note or request edits.\n" + draft["text"],
            name="review",
            choices=[{"id": "approved"}, {"id": "changes_requested", "fields": {"feedback": "text"}}],
        )
        if verdict["choice"] == "approved":
            return draft
        draft = await wf.fork(
            draft["checkpoint"], "Revise the draft.", name="fix", data={"feedback": verdict["feedback"]},
        )

workflow(name="Review a release note", inputs={"topic": "text"}, run=run)
```

Cada llamada con `await` es un paso. `wf.ask` espera a una persona, y `wf.fork` inicia un chat nuevo desde el punto de control de una respuesta anterior.

Usa **Insertar fragmento de Python** para añadir código en la posición del cursor. Puedes deshacer la inserción en un solo paso.

1. Abre la pestaña **Simular**. En **Respuesta**, elige **Aprobar inmediatamente** y selecciona **Simular**. El escritor produce el borrador A. La revisión lo aprueba y el flujo de trabajo devuelve A.
2. En el mismo borrador, elige **Solicitar cambios dos veces** y simula de nuevo. La primera solicitud bifurca el punto de control del borrador A con comentarios para producir B. La segunda bifurca el punto de control de B para producir C. La tercera revisión aprueba C.
3. Elige **Inspeccionar el primer cambio** y expande **Comparar entradas y resultado**. Busca la primera revisión en la que cambió la decisión. En una ejecución en vivo, una persona aporta esa decisión y cualquier comentario solicitado.

La pestaña **Simular** muestra el grafo junto a los controles del escenario. Arrastra el divisor o usa las teclas de flecha para redimensionarlos. En un teléfono, el grafo y los controles se apilan. La simulación usa respuestas sintéticas y no necesita ningún agente ni ejecución en vivo. Funciona con ediciones sin guardar. Una entrada `model` o `project` usa el mismo selector que el cuadro de diálogo de ejecución. Para una entrada `model`, un campo plegable aparte contiene JSON de prueba para la simulación, incluso cuando no tienes conexión.

## Guardar revisiones {#save-revisions}

**Guardar** almacena una revisión inmutable en el espacio de trabajo del controlador. Con ediciones sin guardar, **Ejecutar** pasa a ser **Guardar y ejecutar**, que almacena primero una revisión nueva. La ejecución indica entonces la revisión que usa. **Historial** lista las revisiones anteriores. Selecciona una para comparar códigos fuente con **Comparar guardados**, ejecutar esa revisión o restaurar su código fuente en un borrador.

Los borradores y los escenarios permanecen en este navegador y se borran al cerrar sesión o al confirmar un cambio de cuenta. Las revisiones guardadas y las ejecuciones permanecen en el controlador.

## Valores predeterminados de ejecución {#run-defaults}

Los **Valores predeterminados de ejecución** se guardan con el flujo de trabajo y se aplican a cada paso que deja una elección abierta. Ábrelos desde la barra de herramientas del editor o desde el menú de un flujo de trabajo guardado. Cambiar los valores predeterminados de un flujo de trabajo guardado almacena una revisión nueva, porque forman parte del código fuente guardado.

| Ajuste | Efecto |
| --- | --- |
| Agente y modelo | El agente, proveedor, endpoint, modelo y modo de razonamiento predeterminados para los pasos conversacionales sin su propio modelo |
| Ruta del proyecto | El ejecutor y la carpeta predeterminados para los pasos sin su propio proyecto |
| Entradas | Valores guardados que rellenan previamente cada entrada al iniciar una ejecución |
| Permisos del proveedor | El modo de permisos del proveedor para los pasos sin su propio modo |
| Restricción de Garcon Script | **Usar las reglas del ejecutor**, **Solo lectura** o **Desactivado** para los agentes que inicia el flujo de trabajo |
| Restablecer valores predeterminados | Borra todos los valores predeterminados |

Un paso usa primero su propio argumento, luego una elección que hagas en **Valores predeterminados de ejecución** del cuadro de diálogo de ejecución y después el valor predeterminado guardado de ejecución. Un paso sin ninguno de ellos usa los valores predeterminados del ejecutor y del agente. Un paso de Shell ignora los valores predeterminados del modelo. Una selección que hagas en el cuadro de diálogo de ejecución se guarda con la ejecución y se reutiliza en la reproducción y en las programaciones. Iniciar una ejecución nunca cambia el flujo de trabajo guardado ni sus permisos. Una restricción de Script solo puede limitar las [reglas del ejecutor](/es/permissions/#script-rules), que siguen siendo el límite máximo.

## Elegir modelos y proyectos {#choose-models-and-projects}

Declara una entrada `model` para que una persona elija el agente y el modelo para un tipo de paso, y una entrada `project` para elegir dónde se ejecuta un paso. Pasa ambas a cada paso. Varios pasos pueden compartir una entrada.

```python
async def run(wf, inputs):
    result = await wf.start_chat_blocking(
        "Review the changes.", name="review", model=inputs["reviewer"], project=inputs["project"],
        data={"task": inputs["task"]},
    )
    return await wf.start_chat_blocking(
        "Apply the review.", name="write", model=inputs["reviewer"], project=inputs["project"],
        data={"review": result["text"]},
    )

workflow(
    name="Revise",
    inputs={"task": "text", "project": "project", "reviewer": "model"},
    run=run,
)
```

Cada selector de `model` usa el catálogo del ejecutor que elijas para él. Cada selector de `project` tiene un ejecutor y una ruta, con las mismas rutas fijadas y el mismo explorador de carpetas que Nuevo chat. Un modelo y un proyecto deben estar en el mismo ejecutor, y Garcon rechaza un paso que mezcle dos. Usa `{"type": "project", "allow_new": True}` para una carpeta de destino que aún no existe. Garcon nunca usa otro modelo en su lugar. Una selección ausente, o una que no está disponible en su ejecutor, bloquea el inicio e indica el problema.

Usa entradas de lanzamiento para valores que conoces antes de la ejecución, como el texto de la tarea y un modelo. Usa `wf.ask` para valores que conoces durante la ejecución. Una pregunta puede pedir un modelo o un proyecto además de texto. Un flujo de trabajo puede no declarar ninguna entrada y hacer su primera pregunta con `wf.ask`.

La cuota y los mecanismos de reserva pertenecen al flujo de trabajo. Un resultado de paso registrado o una entrada de lanzamiento pueden indicar a Python qué modelo usar. Garcon no comprueba la cuota ni reintenta por sí solo un paso fallido o incierto. La [guía del motor de flujos de trabajo](https://github.com/cfal/garcon/blob/main/docs/workflow-engine.md) incluye un recorrido completo.

## Pasos, recibos y resultados {#steps-receipts-and-results}

Un paso es una llamada con `await`. `wf.start_chat_blocking` inicia un chat y devuelve su respuesta, con `text` y un `checkpoint` que puedes pasar a `wf.fork`. `wf.run_shell_blocking` ejecuta un comando literal en el ejecutor del proyecto y devuelve su `exit_code`, `output` y `complete`. Garcon conserva los últimos 64 KiB que imprime un comando. Si la salida estándar supera 192 KiB como cadena JSON, Garcon conserva el sufijo más largo que quepa. Cualquiera de los dos recortes establece `complete` en `False`, así que compruébalo antes de confiar en toda la salida. Ambos aceptan `data=` para la entrada del prompt o del comando.

`wf.start_chat` y `wf.run_shell` devuelven un recibo en cuanto se acepta el turno, así que puedes iniciar varios y recoger las respuestas en orden con `wf.get_turn(receipt)`. `wf.resume_chat` añade un turno a un chat existente. Con `allow_steer=True` puede redirigir un turno que ya está en ejecución.

Un turno fallido o interrumpido pausa la ejecución en **Requiere atención** por defecto, o vuelve a Python cuando `check=False` para que Python pueda manejarlo. Solo un fallo reintentable ofrece **Reintentar**, que inicia un intento nuevo. Garcon nunca reenvía un prompt por sí solo.

## Iniciar trabajo real {#start-real-work}

Elige **Ejecutar** en un flujo de trabajo guardado para revisar sus entradas e iniciarlo de inmediato. Una programación es opcional.

1. El cuadro de diálogo de ejecución muestra la revisión y un control por cada entrada. Las entradas de texto admiten varias líneas. Una entrada `model` usa el selector de modelo de Configuración. Una entrada `project` usa el selector de ejecutor y **Ruta del proyecto** de Nuevo chat, con las rutas fijadas de ese ejecutor debajo y acciones para explorar o fijar.
2. Si algunos pasos heredan su modelo, abre **Valores predeterminados de ejecución** para ver **Modelo predeterminado para esta ejecución**. Es el mismo selector de modelo que en Configuración. Empieza en tus valores predeterminados guardados de ejecución y se aplica a los pasos conversacionales sin un modelo propio. Elegir otro agente o modelo allí sobrescribe los valores predeterminados solo para esta ejecución, y **Borrar** vuelve a ellos. Tu flujo de trabajo guardado no cambia, y sus permisos tampoco.
3. Rellena las entradas. Una nota explica que los pasos posteriores pueden reutilizar estas selecciones en esta ejecución. Luego revisa **Pasos**. Enumera cada llamada del código fuente, incluida una llamada que esta ejecución puede omitir. Cada paso muestra su prompt o comando, agente y modo de permisos. Abre un paso para ver su ejecutor, carpeta, modelo, proveedor y restricción de Script resueltos. Un modelo o proyecto que el flujo de trabajo elige más tarde se muestra como **Se elige más adelante**.
4. Cuando hay varios ejecutores configurados, elige uno para un campo de proyecto para ver las rutas fijadas de ese ejecutor. Abre **Valores predeterminados de ejecución** y establece **Límite de lanzamientos** para un límite de lanzamientos opcional. Un límite vacío significa que no hay límite.
5. Elige **Ejecutar**. Cuando un paso omite permisos, el botón dice **Ejecutar omitiendo permisos** y un aviso explica que esos agentes pueden usar herramientas del proveedor sin preguntar. Las reglas de Script siguen aplicándose.

En una ejecución iniciada manualmente, un agente del flujo de trabajo puede pausarse por una regla Preguntar. Respóndela en el chat de ese agente. Las preguntas del flujo de trabajo aparecen en la ejecución. Una ejecución programada nunca se ejecuta omitiendo permisos ni aprueba Preguntar por sí sola.

**Ejecutar omitiendo permisos** cubre el trabajo de la vista previa para esta ejecución. Los pasos posteriores que inician, reanudan o redirigen los propios chats de la ejecución dentro de ese ámbito no necesitan más confirmación. Cuando una respuesta a una pregunta posterior añadiría un modo que omite permisos, la pregunta muestra los ajustes y el destino afectados y ofrece **Enviar omitiendo permisos**.

Si un ajuste, una carpeta o una elección de modelo previsualizados cambian después de la vista previa, Garcon rechaza el inicio y no crea ninguna ejecución. El cuadro de diálogo muestra una vista previa nueva con el mensaje. Iniciar requiere entonces otro clic en **Ejecutar**, o en **Ejecutar omitiendo permisos** si la nueva vista previa necesita omitir permisos. Una vista previa nueva nunca inicia la ejecución por sí sola.

Una vez iniciada una ejecución, su revisión guardada, sus entradas de lanzamiento, sus destinos y sus ajustes aprobados permanecen fijos. Guardar una revisión nueva o cambiar los **Valores predeterminados de ejecución** nunca cambia una ejecución que ya empezó. Las reglas activas del ejecutor siguen aplicándose en cada paso, y un paso cuya carpeta o modelo ya no coincide con la ejecución se rechaza en lugar de moverse. **Ampliar límite** solo puede elevar el límite de lanzamientos y nunca cambia modelos, carpetas ni permisos. Una respuesta que añade un modo que omite permisos usa **Enviar omitiendo permisos** una vez para ese ámbito.

Si se pierde una respuesta de lanzamiento, revisa la barra lateral antes de iniciar otra. Vuelve a abrir la misma revisión con las mismas entradas y elige **Reintentar inicio** para recuperar la ejecución que ya había empezado. Consulta la [guía del motor de flujos de trabajo](https://github.com/cfal/garcon/blob/main/docs/workflow-engine.md) para la creación y la recuperación.

## Vigilar pull requests {#watching-for-pull-requests}

Garcon no inicia ningún flujo de trabajo a partir de un evento de pull request. La [vista de pull requests](/es/pull-requests/) cubre la exploración. Para revisar cada pull request nuevo, compón pasos ordinarios de flujo de trabajo.

- Inicia un chat en un ejecutor que haya iniciado sesión en GitHub, como uno con shell y `gh`. Indícale en el prompt que espere, vuelva a comprobar y termine cuando encuentre un pull request nuevo.
- Para informar de varios hallazgos, da a ese paso una señal con `signal=` y `schema=`, e indica al agente en el prompt que ponga una llamada `emit_signal` por pull request, como máximo 64 elementos, en un bloque al final de su respuesta sin ninguna llamada a herramientas después. `wf.each_signal` inicia una devolución de llamada por cada elemento informado una vez que Garcon evalúa ese bloque, como un paso de revisión, en lugar de mientras el agente continúa entre llamadas a herramientas. Para resultados incrementales a lo largo del tiempo, usa pasos productores separados. Una pregunta con `choices=` puede condicionar lo que ocurre después.
- `wf.sleep_until` pausa la ejecución hasta una fecha límite. Un paso de Shell como `wf.run_shell_blocking("gh pr list", project=project)` es una forma opcional de ejecutar una comprobación, y cada sondeo es un paso y un temporizador.

## Ejecuciones en la barra lateral {#runs-in-the-sidebar}

Las ejecuciones aparecen en la misma lista de la barra lateral que los chats, con su estado y su origen. Con el anidamiento activado, una ejecución iniciada por un chat se sitúa debajo de él y no se puede mover a otro chat. Detener el chat deja la ejecución activa. Eliminar el chat mueve la ejecución al nivel superior. La barra lateral carga los chats y las ejecuciones juntos y muestra un solo estado de carga. Una ejecución se agrupa bajo su ejecutor y su proyecto principales, y los chats que creó se sitúan debajo con la sangría habitual. Expande una ejecución para abrir los chats mostrados debajo. Un chat que una ejecución solo reanudó o redirigió conserva su propio chat principal. Cada chat aparece una vez, y la agrupación no concede permisos adicionales de chat.

Cuando los chats están anidados, los chats hijos de flujos de trabajo siguen la opción **Mostrar chats delegados inactivos** de la barra lateral, que por defecto es **Solo con errores sin leer**. Los chats en procesamiento y el chat seleccionado siempre pasan el filtro. Si la ejecución está contraída, expándela para verlos. La búsqueda también revela las coincidencias ocultas. El modo plano mantiene todos los chats en la lista. Ocultar o mostrar un chat hijo nunca cambia qué chats posee una ejecución para su eliminación.

Puedes cambiar el nombre de cualquier ejecución, activa o archivada, desde **Cambiar nombre** en el menú de su fila o con el atajo de cambio de nombre de chat (`Ctrl+R` por defecto) cuando la ejecución está seleccionada. Cambiar el nombre solo modifica el nombre visible de la ejecución. Actualiza lo que encuentran las búsquedas por nombre y por título, nunca cambia su lugar en la lista y nunca cambia el nombre del flujo de trabajo guardado ni de ninguna otra ejecución o chat. **Ver ejecuciones** y `workflow:id:<id>` siguen encontrando la ejecución a través de su flujo de trabajo guardado.

Una ventana muestra un chat o una ejecución a la vez. Seleccionar una ejecución o un chat de una ejecución en la barra lateral reutiliza la ventana actual y enfoca un destino que ya está abierto, incluso cuando **Intercambiar chats ya abiertos al arrastrar o seleccionar un chat delegado** está activado. El botón de bandeja de flujo de trabajo de un chat de una ejecución sigue en cambio ese ajuste de chats delegados. En escritorio, intercambia cuando el ajuste está activado y, cuando está desactivado, enfoca una ejecución ya colocada o, si no, reemplaza el chat actual. En móvil, el botón de bandeja muestra el flujo de trabajo en lugar del chat visible y reutiliza una vista de ejecución existente.

En escritorio, arrastra una ejecución desde la barra lateral al centro de una ventana para reemplazar su chat o ejecución, o a un borde para abrir una división. Si la ejecución ya está abierta, Garcon la enfoca. Con **Intercambiar chats ya abiertos al arrastrar o seleccionar un chat delegado** activado, soltarla sobre otro chat o ejecución visible intercambia los dos.

Abre una ejecución desde la [búsqueda](/es/search/#open-a-chat-or-run-from-search), o restringe la lista con `workflow:` para todas las ejecuciones, `workflow:release` para las ejecuciones cuyo nombre visible contiene ese texto o cuyo ID de definición coincide, `workflow:"Release notes"` para ejecuciones con ese nombre visible exacto, o `workflow:id:<id>` para la identidad de su flujo de trabajo guardado entre cambios de nombre. Añade `is:archived` para incluir ejecuciones archivadas. **Ver ejecuciones** aplica el filtro de identidad, y abrir una ejecución lo mantiene. Borra la búsqueda para restaurar la lista combinada.

Selecciona una ejecución para abrirla en el panel principal. El encabezado muestra su estado, revisión y origen. **Detener** aparece solo en este panel principal de la ejecución mientras está activa, y bloquea el trabajo nuevo y solicita la cancelación de los turnos activos que posee la ejecución. **Traza** muestra el grafo y **Código fuente fijado** muestra el código fuente exacto usado por la ejecución. Selecciona un paso para ver sus entradas, resultado y código fuente, y luego abre su chat. **Reintentar** aparece solo para intentos fallidos reintentables de una ejecución activa e inicia un intento nuevo con los ajustes de lanzamiento originales. Un paso cuyo fallo ya recibió Python no tiene **Reintentar**. Un intento con un resultado desconocido nunca ofrece **Reintentar** ni un reenvío. Revisa primero su chat o su ejecutor y luego usa **Abandonar ejecución** donde se ofrezca para terminar la ejecución y conservar su evidencia. Una pregunta pendiente muestra sus campos, o sus opciones para una decisión. Una ejecución terminada muestra su resultado. Solo las ejecuciones de flujos de trabajo guardados ofrecen **Ejecutar de nuevo**.

La opción **Detalles** del menú de la fila de una ejecución muestra su estado y origen, su ejecutor y proyecto, y botones para copiar el ID de la ejecución y el ID de su flujo de trabajo guardado cuando lo tiene.

En escritorio, haz clic derecho en una fila de ejecución o abre su menú de puntos suspensivos para abrir el mismo menú. En móvil, toca el botón de menú de la fila. Además de las acciones para expandir y mover ramas donde se ofrezcan, el menú contiene **Fijar** o **Desfijar** en ejecuciones sin archivar, **Archivar** cuando está disponible, **Cambiar nombre** en ejecuciones activas o archivadas, **Detalles** y un **Eliminar** en rojo en ejecuciones finalizadas sin intentos sin resolver. No tiene **Detener** ni acciones exclusivas de chat como **Compartir** o **Seleccionar**. Usa **Detener** en el panel principal de la ejecución en su lugar.

Una ejecución activa no se puede archivar. **Archivar** aparece en ejecuciones finalizadas sin archivar una vez que los intentos ya asignados han terminado y no hay ninguna cancelación de Detener pendiente. Las ejecuciones completadas, fallidas y detenidas también necesitan que sus resultados desconocidos estén resueltos, mientras que una ejecución abandonada puede conservar evidencia de intentos desconocidos al archivarse una vez que sus intentos en ejecución han terminado. Archivar oculta la ejecución y los chats que posee a la vez, y las ejecuciones archivadas siguen siendo buscables con `is:archived`. El código fuente, los resultados y el historial se conservan.

**Eliminar** siempre quita la ejecución y todos los chats que posee, incluidos los chats hijos delegados que más tarde se movieron bajo otros chats. Una confirmación de **Eliminar ejecución** te pide confirmar con **Eliminar**. Cuando la ejecución posee chats, enumera cada uno por nombre e ID en **Chats que se eliminarán (N)** y, cuando no posee ninguno, omite la lista y dice solo que se elimina la ejecución. Los chats que la ejecución solo contactó, reanudó o redirigió nunca se enumeran y conservan su transcripción y su chat principal. Si la lista de chats de la ejecución cambia mientras el cuadro de diálogo está abierto, **Eliminar** se desactiva hasta que canceles y lo vuelvas a abrir. Si la eliminación se detiene a medias, la ejecución y sus chats restantes se archivan y no se elimina nada más. Garcon nunca la termina por sí solo, ni siquiera después de un reinicio. Puedes confirmar de nuevo la lista restante desde un cuadro de diálogo recién abierto. Las ejecuciones activas, las ejecuciones con intentos sin resolver y las ejecuciones con una cancelación de Detener pendiente no se pueden eliminar.

Las ejecuciones archivadas permanecen hasta que las elimines. Garcon nunca quita una ejecución archivada por sí solo, y la acción **Eliminar** de una ejecución archivada sigue disponible una vez que no tiene intentos sin resolver.
