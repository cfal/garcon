---
title: "Modelos locales"
description: "Conecta Ollama a Garcon, descubre y guarda modelos locales, y resuelve la accesibilidad del endpoint desde el ejecutor seleccionado."
---

Garcon usa modelos locales a través de proveedores de API compatibles. El servidor de modelos debe ser accesible desde el ejecutor que ejecuta el agente, que puede ser distinto del equipo del controlador o del navegador.

## Preparar Ollama {#prepare-ollama}

En el equipo de ejecución, inicia Ollama y descarga un modelo:

```sh
ollama pull llama3.1:8b
curl http://localhost:11434/api/tags
```

El segundo comando debería listar los modelos disponibles. Instala y configura Ollama por separado; asignar un proveedor en Garcon no lo instala ni descarga los pesos de los modelos.

## Añadir el proveedor {#add-the-provider}

1. Abre **Configuración > Servidor > Proveedores**.
2. En Proveedores personalizados, elige Añadir proveedor y luego **Añadir Ollama** en la sección del protocolo correspondiente.
3. En **Disponible en**, selecciona los ejecutores que pueden usar este proveedor. **Local** empieza seleccionado. Para una configuración solo remota, desmarca **Local** y selecciona el worker previsto.
4. Usa `http://localhost:11434` para Anthropic Messages o `http://localhost:11434/v1` para acceso compatible con OpenAI. Cambia el host cuando Ollama se ejecuta en otro lugar.
5. Deja la clave en blanco para una instancia local de Ollama sin autenticación. Establece **Probar desde** en el equipo que debe contactar con Ollama, y luego obtén los modelos y guarda. **Probar desde** controla solo las pruebas y la detección. No cambia las asignaciones.

Garcon lee el inventario de modelos de Ollama desde el ejecutor seleccionado y etiqueta los modelos locales con `(local)`. Claude Code y el chat directo pueden usar el protocolo de Anthropic; Codex y el chat directo pueden usar protocolos compatibles con OpenAI. Codex requiere compatibilidad con la API de Responses.

## Seleccionar y mantener modelos {#select-and-maintain-models}

Crea el chat en un ejecutor asignado y selecciona el modelo bajo ese proveedor. Un chat no puede cambiar entre modelos locales y en la nube a mitad de sesión; inicia un chat nuevo para ese cambio.

Después de descargar otro modelo, vuelve a usar Obtener modelos y guarda el inventario. Para varios equipos con conjuntos de modelos distintos, usa perfiles separados. Compartir un perfil significa compartir su lista de modelos guardada además de la configuración del endpoint.

## Solución de problemas {#troubleshooting}

- **Conexión rechazada:** ejecuta la comprobación con `curl` en el ejecutor, no solo en el equipo de tu navegador.
- **Las solicitudes llegan a un proxy:** comprueba el [proxy del proveedor](/es/providers/#provider-proxies) e incluye el host de Ollama en su lista de excepciones.
- **Modelo ausente:** verifica la asignación, actualiza el inventario guardado del proveedor y elige el protocolo o la integración correctos.
- **Funciona en el host, pero no en Docker:** `localhost` dentro del contenedor es el propio contenedor. Configura una dirección accesible y una política de red adecuada.
- **Tráfico a la nube inesperado:** la inferencia local no cambia automáticamente la generación de títulos, la mejora de prompts ni otros modelos configurados de una sola consulta. Revisa esas preferencias en **Automatización**.

Usar un endpoint local es una elección de enrutamiento, no una promesa general de que cada función configurada se ejecuta sin conexión.
