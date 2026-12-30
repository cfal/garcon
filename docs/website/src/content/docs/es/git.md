---
title: "Git y worktrees"
description: "Revisa diffs e historial, prepara líneas o bloques individuales, gestiona worktrees y haz commit de los cambios en el equipo correcto."
---

Revisa el estado del repositorio, no solo el resumen de un agente. Las vistas de Git se ejecutan sobre el ejecutor y el checkout seleccionados, usando la configuración y las credenciales de Git de esa cuenta.

## Inspeccionar y comparar {#inspect-and-compare}

Abre Git junto al chat. Confirma el equipo, la carpeta y la rama. Inspecciona los archivos preparados, sin preparar y sin seguimiento, y luego abre el diff pertinente. Usa las vistas de historial o comparación para revisar un rango de revisiones en lugar de solo el árbol de trabajo.

La interfaz incluye estado del repositorio, ramas, historial, comparaciones, blame, vistas de grafo y estado de conflictos. Las preferencias de comparación se conservan por chat cuando corresponde. Actualiza tras los cambios externos antes de actuar sobre un diff antiguo.

## Preparar con precisión {#stage-precisely}

Prepara líneas, bloques, archivos o carpetas individuales. Inspecciona el resultado preparado por separado: un archivo con cambios preparados y sin preparar no significa que todas sus ediciones se incluyan en el commit. Quita de preparados los cambios no deseados antes de escribir el commit.

Ejecuta las pruebas específicas del proyecto en un terminal e inspecciona su salida. Un mensaje verde en la conversación no sustituye a comprobar el resultado real. Mantén intactos los cambios hechos por el usuario que estén fuera de la tarea del agente.

## Commit y push {#commit-and-push}

Usa el panel de Commit para revisar el conjunto preparado e introducir un mensaje significativo. La generación opcional de mensajes de commit usa el modelo y el ejecutor configurados en **Configuración > Servidor > Automatización**. Su ubicación de ejecución es independiente del ejecutor de Git del repositorio.

Configura la identidad de Git, las credenciales SSH/HTTPS y el acceso remoto en el equipo del repositorio o dentro de su contenedor. El push usa esas credenciales, no tu inicio de sesión en el navegador. Revisa con cuidado las acciones destructivas como descartar o revertir; detener un agente no deshace un commit.

## Worktrees y trabajo simultáneo {#worktrees-and-concurrent-work}

Usa worktrees de Git separados cuando dos agentes puedan editar los mismos archivos. Selecciona el worktree previsto en Nuevo chat o en el selector de destino. Bifurcar un chat por sí solo no crea un worktree ni copia archivos sin commit.

Las ramas, los stashes, los remotos, los worktrees y los conflictos siguen siendo operaciones del repositorio. En equipos remotos, la pérdida de la conexión masiva puede afectar a las lecturas de Git mientras los controles del chat siguen conectados. Inspecciona el estado de conexión del ejecutor antes de tomar una actualización fallida como un diff vacío.

Para leer los pull requests abiertos del mismo checkout, consulta [pull requests](/es/pull-requests/).
