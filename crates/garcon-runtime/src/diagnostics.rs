use std::error::Error;

use garcon_base::errors::DiagnosticError;

use crate::agents::integration_registry::IntegrationLifecycleErrors;

pub(crate) fn runtime_diagnostic<'a>(
    error: &'a (dyn Error + 'static),
) -> Option<&'a dyn DiagnosticError> {
    macro_rules! diagnostic {
        ($($ty:ty),* $(,)?) => {
            $(if let Some(error) = error.downcast_ref::<$ty>() {
                return Some(error);
            })*
        };
    }
    diagnostic!(IntegrationLifecycleErrors);
    None
}
