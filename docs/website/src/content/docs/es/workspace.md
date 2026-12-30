---
title: "Navegación del espacio de trabajo"
description: "Organiza hasta 25 ventanas de escritorio según el espacio disponible, navega por pestañas y vistas de proyecto, organiza chats y usa el espacio de trabajo desde un teléfono."
---

El espacio de trabajo reúne chats, archivos, Git y terminales en el mismo navegador. Las ventanas de escritorio organizan vistas; no inician controladores separados ni aíslan los cambios del repositorio.

## Ventanas y pestañas {#windows-and-tabs}

Usa el menú para añadir vistas de una ventana para abrir chats, Archivos, Git, [pull requests](/es/pull-requests/), historial, comparación, Mapa de chats, Lienzo, Tablero de chats, Tickets, una [pestaña del navegador](/es/browser/) o un terminal. Abre [Flujos de trabajo](/es/workflows/) desde el menú **Más acciones** de la barra lateral. Divide junto a una vista existente y redimensiona la partición según la tarea. Mueve pestañas entre ventanas cuando el trabajo cambie.

El espacio de trabajo de escritorio admite hasta 25 ventanas. Cada división debe dejar ambas ventanas nuevas con al menos 360 px de ancho y 240 px de alto. Si no puedes dividir una ventana, sal de la pantalla completa y dale más espacio a la ventana.

Cada ventana tiene su propia pestaña activa. Una ventana en pantalla completa se concentra temporalmente en una vista sin descartar el resto de la distribución. Cerrar una vista no es la misma operación que eliminar un chat o detener un agente. Comprueba el trabajo en ejecución en la barra lateral antes de dejarlo desatendido.

Para la revisión de código, abre Git Workbench junto al chat. Usa Mapa de chats para rastrear bifurcaciones y traspasos, o sigue el trabajo delegado en la barra lateral. Evita abrir más ventanas de las que tu pantalla pueda mostrar con comodidad.

[![Chat sobre una caché que tiene en cuenta la revisión con resultados de TypeScript y de pruebas de regresión junto a Git Workbench mostrando archivos preparados, sin preparar y sin seguimiento](../../../../../../screenshots/readme-development-loop-dark.png)](/screenshots/readme-development-loop-dark.png)

## Organización de la barra lateral {#sidebar-organization}

Cambia el nombre de los chats para que describan su resultado. Etiqueta el trabajo relacionado, fija las conversaciones a las que vuelves y archiva el trabajo completado en lugar de borrar contexto útil. Los filtros y las búsquedas guardadas hacen manejables las colecciones grandes; el orden manual te permite situar un chat al principio o al final de su sección.

La barra lateral carga los chats y las [ejecuciones de flujos de trabajo](/es/workflows/#runs-in-the-sidebar) como una sola lista. Una ejecución usa la misma fila, agrupación, orden, fijación y archivado que un chat, y los chats que creó se sitúan debajo de ella. La [búsqueda](/es/search/) abre un chat o una ejecución directamente, y `workflow:` restringe la lista a las ejecuciones.

Deshacer al archivar restaura los chats confirmados como archivados, incluido el subconjunto confirmado de un lote parcialmente exitoso. Deshacer cambia el estado de archivado, no tu selección. La eliminación es una operación destructiva aparte.

## Contexto de proyecto y equipo {#project-and-machine-context}

Inspecciona el ejecutor y el directorio antes de abrir un terminal, cambiar archivos o preparar cambios en Git. Nuevo chat limita la exploración de directorios, las rutas fijadas, los worktrees y los modelos al equipo elegido. Las vistas pueden seguir apuntando a repositorios diferentes; el chat seleccionado no es motivo para suponer que todos los paneles abiertos cambiaron de destino.

## Móvil {#mobile}

En pantallas estrechas, usa la navegación de Chat, Git y Archivos. **Abrir terminal** en el menú del chat vuelve a un terminal en ejecución en el equipo del chat o inicia uno allí. **Terminal** permanece en la barra hasta que termines todos los terminales; para mantenerlo allí todo el tiempo, actívalo en **Configuración > Aplicación > Apariencia > Barra de navegación móvil**. Las demás vistas están disponibles mediante sus menús en lugar de comprimir en el teléfono la tira de pestañas de escritorio. **Abrir PRs** en el menú del chat muestra los [pull requests](/es/pull-requests/) del proyecto seleccionado. La navegación de retorno conserva el contexto que la invocó cuando está disponible.

Usa la vista de lista del lienzo para una lectura estructurada en una pantalla pequeña. Las preferencias de distribución y de aspecto pertenecen a tu navegador; un teléfono no necesita imitar la distribución de tu escritorio.

[![Chat de revisión de lanzamiento en móvil](../../../../../../screenshots/readme-mobile-coordination-dark.png)](/screenshots/readme-mobile-coordination-dark.png)

## Teclado y apariencia {#keyboard-and-appearance}

Abre **Configuración > Aplicación > Atajos de teclado** para inspeccionar, cambiar o desactivar asignaciones. La paleta de comandos tiene como valor predeterminado Cmd/Ctrl+P. Usa **Apariencia** para temas y navegación móvil y **Comportamiento** para la ubicación de archivos y los disparadores de fragmentos.

Para tareas detalladas, continúa con los [controles del chat](/es/chats/), la [revisión de Git](/es/git/) o los [tickets](/es/tickets/).

## Más tareas del espacio de trabajo {#more-workspace-tasks}

<div>
<p id="model"><a href="/es/concepts/">Conceptos básicos</a>: ejecución, proyectos y organización.</p>
<p id="first-chat"><a href="/es/getting-started/#start-your-first-chat">Iniciar un primer chat</a> con un proyecto y un modelo explícitos.</p>
<p id="control"><a href="/es/queues-and-steering/">Controlar los turnos en vivo</a>: encolar, redirigir, pausar y detener.</p>
<p id="organize"><a href="/es/boards/">Tableros de chats</a>, <a href="/es/canvases/">Lienzo</a> y <a href="/es/chat-map/">Mapa de chats</a> organizan aspectos distintos del trabajo.</p>
<p id="context"><a href="/es/preambles/">Preámbulos</a>, <a href="/es/snippets/">fragmentos</a> y <a href="/es/executors/handoffs/">bifurcaciones y traspasos</a> gestionan el contexto.</p>
<p id="search"><a href="/es/search/">Encontrar chats</a> mediante filtros y búsqueda en transcripciones.</p>
<p id="review"><a href="/es/git/">Revisar cambios de Git</a> y <a href="/es/pull-requests/">explorar pull requests</a>.</p>
<p id="shortcuts"><a href="/es/keyboard-shortcuts/">Atajos de teclado</a> que se configuran por navegador.</p>
<p id="persistence"><a href="/es/backups/">Almacenamiento y copias de seguridad</a> para distinguir el estado del controlador, del ejecutor y del navegador.</p>
</div>
