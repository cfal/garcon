---
title: "Bifurcaciones y traspasos"
description: "Continúa o bifurca una conversación y cambia explícitamente su ejecutor sin asumir que se copian los archivos del proyecto o las sesiones nativas."
---

Para continuar en el mismo checkout con otro agente, [cambia de agente en el editor de mensajes](/es/switching-agents/). Usa el selector de ejecutor para mover el trabajo a otro equipo o `/handoff` para continuar en un chat nuevo.

## Mover un chat a otro ejecutor {#move-a-chat-to-another-executor}

1. Termina o detén el turno actual. Resuelve las entradas en cola y el trabajo en pausa antes de moverlo.
2. Usa el selector de ejecutor junto al selector de modelo del editor de mensajes.
3. Elige el directorio de destino en el equipo de destino. Explora sus carpetas o selecciona una ruta fijada o un worktree.
4. Conserva el agente y el modelo actuales si son compatibles allí, o elige un reemplazo explícito.
5. Confirma **Usar este ejecutor** cuando la carpeta de destino se valide.

Elige el destino y sus ajustes en el cuadro de diálogo. Confirma para mover el chat con el modo de permisos seleccionado, o cancela para conservar la configuración actual. Tu borrador del editor de mensajes permanece en su sitio en ambos casos.

Cambiar solo el modelo deja el ejecutor y la carpeta en su sitio. Para un cambio de ejecutor, el destino recibe un contexto de ejecución nativo nuevo con el contexto de la transcripción transferido. Garcon no copia archivos, cambios de Git, variables de entorno ni el estado de inicio de sesión nativo. Haz push o clona, o sincroniza el checkout de otro modo, antes de moverlo.

Un traspaso a otro ejecutor descarta las aprobaciones pendientes de [Script](/es/garcon-script/) y los permisos de sesión, y aplica las [reglas de Script](/es/permissions/#script-rules) activas del ejecutor de destino. La restricción de inicio guardada del chat y sus [permisos de Script](/es/permissions/#script-permissions-in-a-chat) permanecen con él bajo esas reglas. El turno activo conserva su propia restricción de Script hasta que termina. Garcon se niega a mover un turno de flujo de trabajo activo que no se puede mover de forma segura hasta que termine.

## Continuar en un chat nuevo {#continue-in-a-new-chat}

Usa `/handoff` con un prompt de continuación cuando quieras un chat nuevo con el contexto compactado en lugar de una sesión nativa más larga. Es distinto de cambiar el ejecutor de un chat existente. Los traspasos requieren un chat inactivo y una preparación de contexto adecuada; inspecciona la continuación resultante antes de pedirle que modifique archivos.

## Bifurcar en su lugar {#fork-instead}

Bifurca cuando ambas líneas de investigación deban seguir disponibles. Las capacidades de la integración determinan si están disponibles la bifurcación nativa, la bifurcación en un mensaje seleccionado o la bifurcación durante un turno en ejecución. Una bifurcación no es una instantánea del repositorio. Usa worktrees de Git separados para la edición simultánea. Las bifurcaciones del navegador y de la CLI heredan los ajustes guardados y el modo de permisos del chat de origen, y las bifurcaciones con prompt iniciadas desde el navegador verifican que los ajustes de origen mostrados no hayan cambiado antes de empezar. Cuando el agente aún no ha escrito el punto de bifurcación en el historial nativo, **¿Bifurcar sin historial nativo?** (**Continuar en una nueva sesión si es necesario**) pregunta por el historial de la sesión por separado sin cambiar los permisos.

En Garcon Script, `start_child_chat("Review the changes", copy_history=True)` inicia un chat hijo delegado con la conversación del chat principal hasta la solicitud que lo inicia. Esto requiere los permisos `run_child_chats` y `fork_chat` y registra una bifurcación en el Mapa de chats. Los mensajes posteriores permanecen en sus respectivos chats.

## Fallos y recuperación {#failure-and-recovery}

Si el destino está sin conexión o su carpeta o modelo no son válidos, corrige ese destino en lugar de sustituirlo por Local. Después de un traspaso interrumpido, inspecciona el ejecutor, el proyecto y la transcripción guardados del chat antes de volver a enviar. Una respuesta perdida no demuestra que la propiedad permaneciera en el origen.

Los chats de Shell pueden traspasarse a agentes de IA con el historial de comandos. Los traspasos a Shell, incluidas las transferencias entre ejecutores, se rechazan; inicia un chat de Shell nuevo en su lugar.
