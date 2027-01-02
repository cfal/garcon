---
title: "Permisos y preguntas"
description: "Elige un modo de permisos del agente, define reglas de Script y CLI por ejecutor, y responde a las solicitudes de herramientas y a las preguntas estructuradas."
---

Las aprobaciones de herramientas del proveedor, las reglas de Garcon Script y el acceso a la CLI del ejecutor tienen controles separados. Un modo que omite permisos del proveedor solo afecta a las herramientas del proveedor. Garcon muestra los modos y las decisiones que admite la integración.

## Elegir un modo {#choose-a-mode}

Selecciona el modo de permisos al crear un chat o usando sus controles de configuración compatibles. Guíate por las opciones que aparecen en el menú, porque una opción disponible para Claude Code puede no existir para Amp o Shell.

Los modos de planificación y de solo lectura son útiles al investigar código desconocido. Los modos de edición permiten un conjunto distinto de acciones. Los modos que omiten permisos conceden una autoridad de ejecución amplia.

Para Claude Code, **Omitir permisos** inicia Claude en su modo nativo que omite permisos. **Omitir permisos (manual)** inicia Claude en su modo predeterminado. En ambos modos, Garcon aprueba automáticamente cada solicitud de herramienta que Claude envía para aprobación. Tú sigues respondiendo a los prompts de `AskUserQuestion`. Para las herramientas propias de Claude, ninguno de los dos modos anula una denegación de Claude Code ni una regla de Denegar en el ejecutor. Los comandos de flujos de trabajo y los chats de Shell se ejecutan como la cuenta del ejecutor y no siguen las prohibiciones, los hooks ni el sandbox propios del agente.

Desde la CLI, descubre los valores exactos antes de elegir uno:

```sh
garcon-cli list permissions --agent codex --json
```

Usa el catálogo del ejecutor seleccionado cuando trabajes de forma remota. Una selección de permisos aceptada no es una restricción de acceso a nivel del sistema operativo.

Garcon aplica un modo compatible en cuanto lo eliges, incluido **Omitir permisos**. Cambiar el modelo, el proveedor o la carpeta del proyecto conserva el modo guardado del chat salvo que elijas otro. Si cambias de agente mientras un turno está en ejecución, el modo nuevo se aplica con tu siguiente mensaje. El turno actual y los mensajes en cola anteriores conservan su configuración.

## Responder a las solicitudes {#answer-requests}

Cuando el agente solicita aprobación de una herramienta, inspecciona la operación propuesta en su fila de la transcripción. Aprueba o deniega con los controles ofrecidos. Las preguntas estructuradas pueden pedirte que selecciones opciones o introduzcas una respuesta. Las solicitudes para salir del plan tienen sus propias opciones, incluidas continuar en el mismo chat o elegir **Abrir plan en un nuevo chat** para revisar el plan y elegir ajustes antes de iniciar un chat nuevo.

Las solicitudes pendientes están vinculadas a un turno en vivo específico y a la identidad de la solicitud. Responde solo a la solicitud actual. Una fila resuelta registra lo ocurrido y no ofrece botón de aprobación. Si el ejecutor se está reconectando, espera a que esté listo en lugar de intentar aprobar a través de otro equipo.

Una solicitud de permiso del proveedor de un agente de [flujo de trabajo](/es/workflows/) se responde en el chat de ese agente. Una decisión de flujo de trabajo se responde en la ejecución.

La automatización mediante CLI debería obtener el estado actual y usar `permission-decision` o `permission-answer` con las identidades que devuelva. Consulta la [referencia de la CLI](/es/cli-reference/#wait-and-status) para conocer la sintaxis exacta.

## Reglas de Script {#script-rules}

Cada ejecutor posee las reglas de Script para los asistentes que se ejecutan en él. Las reglas cubren los bloques de [Garcon Script](/es/garcon-script/) y los comandos de agente heredados, y una sola decisión cubre ambos. Abre **Configuración > Servidor > Ejecutores** y elige **Permisos** junto a un ejecutor. Los equipos desconectados siguen siendo editables.

Elige un **Preajuste** para rellenar todas las reglas. Editar una regla cambia a **Personalizado**. Las reglas que faltan en Personalizado significan Denegar. Incluso una selección Personalizado vacía te permite leer el ID del chat actual, usar el almacenamiento privado, añadir una fila a este chat, listar los chats hijos, observar o leer los turnos hijos, listar agentes y modelos, y leer las programaciones y los flujos de trabajo guardados. La regla `workflows` controla crear, cambiar y eliminar flujos de trabajo guardados en todo el espacio de trabajo. Iniciar una ejecución requiere `run_child_chats`. Desactivado desactiva Script.

| Preajuste | Comportamiento de Script dentro del ámbito seleccionado |
| --- | --- |
| Desactivado | Deniega todas las acciones |
| Solo lectura | Permite las lecturas indicadas y deniega las mutaciones |
| Estándar | Conserva todos los permisos de Solo lectura, permite la colaboración habitual y pide permiso para los cambios seleccionados |
| Privilegiado | Pide permiso antes de responder a las solicitudes de otros chats y permite las demás acciones |

Cada regla es **Permitir**, **Preguntar** o **Denegar**. **Permitir** normalmente se ejecuta de inmediato. Cambiar los datos del script sigue requiriendo aprobación a menos que el agente ejecute sus propias herramientas en el modo Omitir permisos. Los chats de API directa siempre necesitan aprobación para estos cambios. **Preguntar** espera tu decisión en el chat. **Denegar** es definitivo.

La regla `snippets` controla si un agente puede leer y guardar fragmentos. Solo lectura impide ambas acciones. Estándar permite leer y pide permiso antes de cada guardado. Privilegiado guarda de inmediato. Antes de aprobar, revisa qué chats y programaciones usan el fragmento. Garcon no conserva la versión anterior.

`run_chats` controla iniciar, reanudar y detener cualquier chat dentro del ámbito. Solo lectura lo deniega, Estándar pide permiso y Privilegiado lo permite. Las llamadas sobre chats hijos comprueban `run_child_chats` por separado. Observar o leer un turno con `watch_turns` o `get_turn` requiere `read_chats` incluso para un hijo directo.

**¿Dónde puede trabajar Script?** limita a qué equipos llegan las reglas.

| Ámbito | Operaciones directas | Listas y búsqueda |
| --- | --- | --- |
| Solo este ejecutor | Ejecutor de origen | Ejecutor de origen |
| Acceso directo a otros ejecutores | Destino conocido en cualquier ejecutor | Ejecutor de origen |
| Todos los ejecutores, incluida la búsqueda compartida | Cualquier ejecutor | Todos los ejecutores |

El origen es el ejecutor que ejecuta el chat desde el que se hizo la solicitud. El valor predeterminado, **Solo este ejecutor**, mantiene todas las operaciones en el origen. **Acceso directo a otros ejecutores** también permite operaciones que indican un ID de chat o de ejecutor conocido en otro equipo. **Todos los ejecutores, incluida la búsqueda compartida** también permite listar y buscar chats entre equipos. El ámbito solo puede restringir una regla. Las reglas de programación se aplican a las programaciones del chat actual en cualquier ámbito.

Los valores predeterminados integrados son reglas **Privilegiado** para Local y para un ejecutor remoto nuevo. Un ejecutor sin reglas de Script guardadas usa **Privilegiado**. **Valores predeterminados** en los ajustes de Ejecutores contiene las reglas que reciben los ejecutores nuevos, tanto para Script como para CLI. Cambiarlos más tarde deja los ejecutores existentes sin cambios.

Una actualización mantiene Script activado. Las reglas guardadas por una versión anterior conservan su nivel. Un conjunto personalizado anterior se convierte en el preajuste que coincide con su regla para iniciar chats: Permitir pasa a **Privilegiado**, Preguntar pasa a **Estándar** y Denegar pasa a **Solo lectura**. Un chat sigue a su ejecutor si esa regla era Permitir. Después de la v0.5.1, cada ejecutor remoto usa **Privilegiado**. Local y los valores predeterminados también, a menos que la regla del espacio de trabajo para iniciar chats fuera Preguntar o Denegar. Los valores predeterminados de CLI de la v0.5.1 se restablecen a Desactivado. Las reglas que no se pueden leer quedan en Desactivado.

Los cambios guardados se aplican a las operaciones nuevas y a los scripts en ejecución, incluidos los de sesiones existentes. Un script en ejecución se detiene en su siguiente paso mientras el cambio esté vigente. Script puede pedir aprobación en cualquier turno, incluso si lo inicia una programación. Las aprobaciones de sesión se aplican a todos los turnos del mismo chat.

### Permisos de Script en un chat {#script-permissions-in-a-chat}

Un chat sigue las reglas de su ejecutor hasta que las restringes para ese chat. Abre **Permisos de Script** en los controles del editor de mensajes o en **Nuevo chat** y elige **Usar la configuración del ejecutor**, **Desactivado**, **Solo lectura**, **Estándar**, **Privilegiado** o **Personalizado**. **Personalizado** abre un cuadro de diálogo que muestra cada acción junto a su límite actual.

El resultado es siempre el más restrictivo entre las reglas del ejecutor, cualquier restricción de inicio y tu elección, por lo que un chat nunca gana acceso. La elección se guarda con el chat y se aplica a las operaciones nuevas y a los scripts en ejecución. **Nuevo chat** la envía con la primera solicitud, por lo que el primer turno ya la cumple. Puedes cambiarla más tarde o volver a **Usar la configuración del ejecutor**. Un [traspaso](/es/executors/handoffs/) conserva la restricción de inicio y la elección del chat bajo las reglas del nuevo ejecutor.

### Aprobaciones {#approvals}

**Responder a las solicitudes de permiso y preguntas de otros chats** se deniega en Solo lectura y Estándar.
En Privilegiado, revisa el otro chat y la respuesta propuesta antes de aprobar.
Cada aprobación cubre una respuesta. Los scripts no pueden aprobar tarjetas de Script.

Revisa la operación y el destino en la tarjeta de aprobación. Elige **Permitir una vez** o, donde se ofrezca, **Permitir durante esta sesión**. El permiso de sesión cubre esa operación y ese destino en ese chat. Termina cuando se reinicia el controlador, cuando cambian las reglas o el ámbito del ejecutor, cuando cambian los permisos de Script del chat o cuando el chat se mueve a otro ejecutor.

Para revocar una aprobación de sesión, abre el chat que la concedió. Mientras ese chat tenga aprobaciones, **Aprobaciones de la sesión (N)** aparece al final de su transcripción, encima del editor de mensajes. Ábrelo para ver cada operación aprobada y elegir **Revocar**.

Las decisiones del proveedor y los comandos de la CLI no pueden responder a aprobaciones de Script. Una restricción establecida cuando se inicia un chat, un hijo o un flujo de trabajo solo puede restringir las reglas del ejecutor.

### Dar trabajo a un chat con más permisos {#giving-work-to-a-chat-with-more-permissions}

Incluso con **Permitir**, Garcon pide permiso antes de que un script dé trabajo a un chat que lo haría con un modo más permisivo: el modo guardado del chat, o el modo que el script selecciona al reanudar el chat. Por ejemplo, un chat en modo Predeterminado necesita aprobación para enviar mensajes, reanudar o redirigir un chat en modo Omitir permisos. Revisa el chat, el agente, los modos y el mensaje antes de aprobar. Los agentes de API directa no tienen herramientas y cuentan como Predeterminado. La aprobación de sesión se aplica solo mientras ambos chats tengan el mismo propietario y esos modos sigan siendo los mismos. Con **Permitir** en turnos interactivos cubre mensajes posteriores a los mismos chats usando la misma operación. Con **Preguntar** o en turnos automáticos cubre solo el mismo mensaje. **Denegar** siempre bloquea la llamada. Las respuestas al chat principal mediante `reply_parent` no activan esta pregunta adicional.

## Reglas de CLI {#cli-rules}

Las reglas de CLI de un ejecutor remoto deciden qué operaciones de `garcon-cli` pueden ejecutar los procesos bajo la cuenta del worker. Son independientes de las reglas de Script y eligen su propio ámbito. Ábrelas con **Reglas de CLI** en los permisos del ejecutor.

Deja **Desactivado** salvo que los procesos de ese worker necesiten la CLI. **Solo lectura** permite metadatos de chat, transcripciones, lectura de tickets y lectura de programaciones. **Privilegiado** permite todas las acciones excepto **Mantenimiento del espacio de trabajo** y desactiva **Permitir la administración de ejecutores**. **Admin** permite todas las acciones. **Personalizado** establece cada acción en **Permitir** o **Denegar**. Los valores predeterminados de CLI integrados para un ejecutor nuevo son **Desactivado**, con todas las acciones denegadas, y el ámbito **Solo este ejecutor**. Una elección Personalizado con todas las acciones denegadas se comporta como Desactivado.

| Ámbito | Acciones directas sobre un destino conocido | Listas y búsquedas de chats | Programaciones compartidas |
| --- | --- | --- | --- |
| Solo este ejecutor | Ejecutor de origen | Ejecutor de origen | Fuera del ámbito |
| Acceso directo a otros ejecutores | Cualquier ejecutor | Ejecutor de origen | Fuera del ámbito |
| Todos los ejecutores, incluida la búsqueda compartida | Cualquier ejecutor | Todos los ejecutores | Sujetas a las reglas de programación |

El ejecutor que ejecuta la CLI es el origen, y estas reglas pertenecen solo a ese worker. **Solo este ejecutor** limita las operaciones de chat que se dirigen a un ejecutor a los chats del propio worker. **Acceso directo a otros ejecutores** también permite un chat o ejecutor conocido en cualquier equipo, incluido Local, mientras las listas y las búsquedas permanecen en el worker. **Todos los ejecutores, incluida la búsqueda compartida** también lista y busca entre ejecutores. Cada operación sigue necesitando su propia regla establecida en **Permitir**. Las operaciones con permiso independiente que no tienen destino de ejecutor, como leer y actualizar tickets, alcanzan los datos de todo el espacio de trabajo en todos los ámbitos. Las programaciones compartidas se aplican solo con el último ámbito.

La CLI de Local es distinta. Usa una conexión privada con el controlador y no tiene reglas de CLI propias. Las reglas de un worker deciden a qué puede llegar ese worker en Local, y la CLI de Local no interviene en ello.

**Permitir la administración de ejecutores** es un interruptor independiente y está desactivado por defecto. Permite a la cuenta del worker cambiar la configuración de ejecutores, revelar secretos de conexión y asignar perfiles de proveedores a otros equipos. Esos equipos pueden entonces recibir credenciales de proveedores. No puede cambiar las reglas de Script ni de CLI, y permanece inactivo mientras todas las acciones de CLI estén denegadas.

Las reglas de un worker se aplican a toda su cuenta del sistema operativo. Los comandos de Shell en ese worker pueden usar sus permisos incluso cuando sus reglas de Script están en Desactivado. Consulta [permisos de CLI](/es/executors/connect/#cli-grants) para conocer las acciones y las reglas de reanudación.

## Mantén explícitas las fronteras {#keep-boundaries-explicit}

Garcon no es un sandbox. Los comandos nativos, los archivos, los terminales y las operaciones de Git usan la autoridad de la cuenta de ejecución. Ni la ruta del proyecto ni los límites del explorador de archivos impiden que los comandos arbitrarios actúen fuera del proyecto. Usa cuentas del sistema operativo, contenedores y controles de red adecuados para el trabajo que permitas.

Un worker con derechos de lectura y de mensajería puede reenviar lo que lee. Revocar una regla no permite retirar datos que ya se enviaron a un proveedor o a un worker.

## Recuperar un turno bloqueado {#recover-a-blocked-turn}

Comprueba si el turno está esperando una aprobación, una pregunta, una decisión de Script, un ejecutor listo o una cola pausada manualmente. Resuelve esa condición primero. Usa Detener para el trabajo que ya no quieras. Cerrar una pestaña o cerrar sesión no lo cancela. Después de una conexión perdida o de un resultado desconocido, inspecciona el estado y el historial nativo antes de repetir la operación.
