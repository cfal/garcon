---
title: "Credenciales entre equipos"
description: "Asigna perfiles de API propiedad del controlador a los ejecutores, configura los inicios de sesión nativos en cada equipo y comprende la divulgación de credenciales."
---

La configuración personalizada de proveedores se guarda en el controlador, pero la disponibilidad se asigna explícitamente a los ejecutores. Los inicios de sesión nativos de los agentes permanecen en el equipo que ejecuta el agente.

## Configurar y asignar un perfil {#configure-and-assign-a-profile}

1. Abre **Configuración > Servidor > Proveedores**.
2. Añade o edita un proveedor personalizado con el protocolo, la URL del endpoint, las credenciales y el inventario de modelos correctos.
3. En **Disponible en**, selecciona los ejecutores permitidos. Desmarca **Local**, que viene preseleccionado, para un perfil nuevo solo remoto.
4. Establece **Probar desde** por separado en el ejecutor previsto. Ejecuta **Probar desde “nombre del ejecutor”** u **Obtener modelos** y luego guarda.
5. Crea un chat en ese ejecutor y selecciona el proveedor asignado y el modelo exacto.

Sin asignación, el proveedor no está disponible; no significa “heredar la configuración de Local”. Un perfil guardado se puede asignar a varios equipos cuando su cuenta, URL, encabezados y lista de modelos deben ser idénticos. Usa perfiles separados cuando esos valores difieran.

## Comprender la resolución de direcciones {#understand-address-resolution}

`localhost`, DNS, las direcciones privadas, la IP saliente y la confianza en TLS pertenecen al ejecutor que hace la solicitud. Un perfil que apunta a `http://localhost:11434` llega a la instancia de Ollama de cada worker seleccionado. Asignarlo no crea un túnel de tráfico de red ni copia un modelo a un equipo.

Un [proxy del proveedor](/es/providers/#provider-proxies) compartido también se ejecuta con la configuración de red del ejecutor. Con **Heredar**, el mismo perfil puede tomar rutas diferentes en equipos diferentes.

El resultado guardado de la detección de modelos pertenece al perfil compartido. Obtener y guardar una lista de modelos cambia lo que ve cada ejecutor asignado. Si los inventarios difieren según el equipo, usa perfiles separados en lugar de sobrescribir repetidamente una lista compartida.

## Credenciales y cambios compartidos {#credentials-and-shared-changes}

El controlador resuelve las credenciales asignadas para el worker autenticado cuando la ejecución las necesita. Da por hecho que la cuenta del sistema operativo del worker ha tenido acceso a toda clave que se le haya enviado. Quitar una asignación impide su uso autorizado futuro; no puede borrar una clave ya obtenida. Rota las credenciales en el proveedor si se ve comprometida la seguridad.

Editar un perfil compartido afecta a todos los ejecutores asignados. Rota una clave en el mismo perfil si conservas la misma cuenta; crea un perfil separado para otra cuenta u otro destino. Revisa los chats, las programaciones y los ajustes de generación afectados antes de eliminar.

## Selecciones no disponibles {#unavailable-selections}

Quitar una asignación deja visibles las selecciones guardadas existentes, pero no disponibles. No selecciona silenciosamente otra cuenta ni otro inicio de sesión nativo. Repara la selección de proveedor y modelo del chat o restaura la asignación. El trabajo en cola vuelve a comprobar la elegibilidad cuando empieza.

Puedes editar las asignaciones de los ejecutores sin conexión. Que el ejecutor esté listo y sea accesible es independiente de la configuración. Un guardado correcto no demuestra que el endpoint remoto responda.

Para modelos locales, consulta [Ollama y endpoints locales](/es/local-models/). Para los permisos de ejecutor, consulta [configuración de conexión](/es/executors/connect/#cli-grants).
