---
title: "Seguridad y autenticación"
description: "Comprende las sesiones de cuenta de Garcon, la confianza en los ejecutores, las credenciales de proveedores, los permisos de CLI, las conexiones cifradas y la respuesta ante incidentes de seguridad."
---

Garcon es un plano de control autohospedado y de un solo usuario para equipos de ejecución de confianza. Los agentes y los comandos de terminal se ejecutan con la autoridad de la cuenta del equipo seleccionado. Garcon no es un sandbox para agentes que no confían entre sí.

## Cuenta y sesiones {#account-and-sessions}

El primer inicio abre `/setup` para crear una cuenta. La autenticación está activada por defecto. **Configuración > Servidor > Autenticación** ofrece cerrar sesión y cambiar el nombre de usuario y la contraseña. Ambos cambios de credenciales requieren la contraseña actual.

Un cambio de credenciales correcto conserva la sesión de la pestaña que lo envió y revoca los tokens de navegador anteriores. Las pestañas del mismo origen adoptan el reemplazo en la medida de lo posible; los demás dispositivos deben iniciar sesión de nuevo. Cambiar el nombre de inicio de sesión no cambia la propiedad de los tickets, las asignaciones ni las etiquetas históricas de autoría.

El controlador posee los archivos privados `auth.json` y `auth-sessions.json`. Las ediciones externas requieren un reinicio; no se admite que varios procesos escriban a la vez. Si falta el estado de la sesión o está dañado, se deniega el acceso. Si se pierde la respuesta a un cambio de credenciales, inicia sesión para conocer el resultado en lugar de reintentar a ciegas.

## Cerrar sesión y equipos compartidos {#logout-and-shared-computers}

Cerrar sesión revoca la sesión actual del navegador, incluidas las pestañas que la comparten, pero no los demás dispositivos. Descarta los borradores locales del navegador e intenta borrar los datos en caché del espacio de trabajo. Esta limpieza se hace en la medida de lo posible, no es un borrado garantizado. Cierra todas las pestañas de Garcon y borra los datos del sitio antes de dejar un equipo compartido.

Cerrar sesión no detiene agentes, procesos de terminal, conexiones de ejecutores ni capacidades de la CLI. El trabajo ya admitido puede terminar. No puede borrar descargas, el historial del portapapeles, las entradas de gestores de contraseñas ni las copias externas. Prefiere la navegación privada y HTTPS en equipos que no te pertenecen.

Restaurar copias de seguridad antiguas de autenticación y del registro de sesiones puede restaurar una autorización antigua. Trata esas copias de seguridad como credenciales.

## Confianza en los ejecutores {#executor-trust}

Cada ejecutor es una frontera de confianza de equipo y de cuenta del sistema operativo. Los subprocesos de proveedores, los archivos, el historial nativo, Git y los terminales comparten la autoridad de esa cuenta. Las raíces de configuración separadas no aíslan los procesos bajo la misma cuenta del sistema operativo; usa cuentas o contenedores separados donde se requiera aislamiento.

Los perfiles de API y sus asignaciones pertenecen al controlador. Un worker asignado puede recibir credenciales al ejecutar una solicitud de proveedor. Da por hecho que la cuenta del worker ha tenido acceso a esas claves. Desasignar un perfil o desconectar el worker no permite retirar una clave ya divulgada; rótala en el proveedor si se ve comprometida la seguridad.

Revisa los [ajustes de proxy](/es/providers/#provider-proxies) antes de guardar un perfil compartido. Cambiar la ruta afecta a las solicitudes futuras de todos los ejecutores asignados, y el tráfico HTTP es legible por el proxy.

Los inicios de sesión nativos, las credenciales de Git, las claves SSH y las cadenas de herramientas son locales del ejecutor. Los límites del sistema de archivos de un proyecto no impiden que los comandos nativos arbitrarios actúen fuera de él.

## Permisos de CLI {#cli-grants}

La credencial de conexión de un worker autentica su enlace con el controlador. La ejecución remota ordinaria funciona con las **Reglas de CLI** del worker en **Desactivado**, el valor predeterminado integrado de un ejecutor nuevo. Las encontrarás junto al enlace de **Permisos** del ejecutor bajo **Configuración > Servidor > Ejecutores**. Las reglas se aplican a la cuenta del sistema operativo del worker. Los comandos de Shell pueden usarlas incluso cuando las reglas de Script del worker están en Desactivado. Consulta [fronteras de permisos](/es/permissions/#keep-boundaries-explicit).

Revisa tanto las [acciones como el ámbito](/es/executors/connect/#cli-grants). **Solo lectura** permite lecturas en el ejecutor de origen. **Privilegiado** permite todas las acciones excepto **Mantenimiento del espacio de trabajo** y desactiva la administración de ejecutores. **Admin** permite todas las acciones. **Personalizado** te permite autorizar acciones concretas en este ejecutor, en ID conocidos en cualquier lugar o entre todos los ejecutores, incluida la búsqueda compartida. Las acciones en otros ejecutores incluyen iniciar trabajo en Local y responder a aprobaciones del proveedor.

**Permitir la administración de ejecutores** es una opción independiente que se activa por cada worker remoto. Está desactivada por defecto y no tiene efecto mientras las reglas de CLI estén en **Desactivado**. Permite la administración de ejecutores, revelar secretos de conexión y asignar perfiles de proveedores existentes a otros equipos. Esos equipos pueden recibir credenciales de proveedores. No puede cambiar las reglas de Script ni de CLI, y solo el operador del controlador puede cambiarlas.

Revocar una regla invalida las autorizaciones temporales anteriores y cancela las esperas del puente en la medida de lo posible. No revierte las operaciones admitidas ni detiene trabajo en ejecución no relacionado.

## Cifrado y credenciales de conexión {#encryption-and-connection-credentials}

Los enlaces de ejecutores requieren autenticación con secreto compartido de Noise y cifrado en ambas direcciones, incluso sobre `ws:`. Usa un secreto aleatorio de 32 bytes generado de forma independiente para cada ejecutor. La biblioteca de Noise subyacente es nueva y no ha sido auditada; las pruebas de integración no son una auditoría de seguridad.

Usa TLS también. TLS protege los metadatos del transporte externo y verifica el certificado del endpoint. Noise no protege el HTTP del navegador, no oculta el momento en que viaja el tráfico, no elimina las denegaciones de servicio ni protege la API de gestión que devuelve los descriptores completos de conexión. Evita los certificados no verificados; instala el certificado correcto o una CA privada de confianza.

Las URL de conexión son credenciales. Mantén su fragmento `#secret` fuera de los commits, los registros habituales, las capturas de pantalla y los argumentos de comandos. Suministra la URL de un worker que inicia la conexión mediante `GARCON_CONTROLLER_URL` desde un secreto privado del servicio. El worker la consume antes de iniciar los procesos hijos de agentes y terminales, pero los administradores aún pueden inspeccionar el entorno inicial.

Las credenciales del receptor de conexiones están en `<config-dir>/executor/executor-secret.json`; los descriptores del controlador están en el archivo privado `executors.json`. Restringe estos archivos, los directorios superiores, las copias de seguridad y las claves privadas de TLS a la cuenta del operador. Los comandos explícitos de revelar URL de conexión imprimen salida sensible.

## Respuesta ante incidentes de seguridad {#compromise-response}

1. Restringe el acceso por red y establece las **Reglas de CLI** del worker en **Desactivado** bajo **Configuración > Servidor > Ejecutores**.
2. Detén el trabajo nativo en el worker según haga falta. Desactivar un ejecutor en uso o editar su conexión puede ser rechazado; estos controles no son un interruptor de emergencia para matar procesos.
3. Desactiva el ejecutor y sustituye su secreto compartido en ambos extremos, conservando su ID si los chats guardados aún lo referencian.
4. Rota cualquier credencial de proveedor, Git u otra que se haya divulgado a la cuenta comprometida.
5. Inspecciona las mutaciones aceptadas y vuelve a conectar solo después de reconstruir la confianza en el worker.

Para un worker que escucha conexiones, detenlo, elimina solo su archivo privado de secreto del receptor, reinicia para generar un secreto nuevo, revélalo explícitamente y actualiza el descriptor del controlador. Para un worker que inicia la conexión, actualiza la conexión guardada del controlador con un secreto aleatorio nuevo y sustituye su credencial de servicio.

La desconexión no es una cancelación. Los turnos nativos pueden continuar durante el periodo de gracia de reconexión; el reinicio del controlador no restaura el estado de ejecución activa. Consulta [recuperación de ejecutores](/es/executors/#offline-and-disconnected-machines).
