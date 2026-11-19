use thermite_core::Schema;
use uuid::Uuid;

use super::ToSchema;

impl ToSchema for Uuid {
    fn schema() -> Schema {
        Schema::uuid()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_a_uuid_to_its_schema() {
        assert_eq!(Uuid::schema(), Schema::uuid());
    }
}
