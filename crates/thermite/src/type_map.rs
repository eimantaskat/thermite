use std::any::{Any, TypeId, type_name};
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

// one value for each key type, named in the Debug output by the key's type
#[derive(Clone, Default)]
pub(crate) struct TypeMap(HashMap<TypeId, (&'static str, Arc<dyn Any + Send + Sync>)>);

impl TypeMap {
    pub(crate) fn insert<Key: 'static>(&mut self, value: Arc<dyn Any + Send + Sync>) {
        self.0
            .insert(TypeId::of::<Key>(), (type_name::<Key>(), value));
    }

    pub(crate) fn get<Key: 'static>(&self) -> Option<&Arc<dyn Any + Send + Sync>> {
        self.0.get(&TypeId::of::<Key>()).map(|(_, value)| value)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn contains(&self, id: TypeId) -> bool {
        self.0.contains_key(&id)
    }
}

// sorted, since the map's own order changes from run to run
impl fmt::Debug for TypeMap {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut names: Vec<_> = self.0.values().map(|(name, _)| name).collect();
        names.sort_unstable();
        formatter.debug_set().entries(names).finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_output_lists_the_key_types_in_order() {
        let mut map = TypeMap::default();
        map.insert::<u8>(Arc::new(()));
        map.insert::<bool>(Arc::new(()));
        map.insert::<char>(Arc::new(()));

        assert_eq!(format!("{map:?}"), r#"{"bool", "char", "u8"}"#);
    }
}
