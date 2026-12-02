//! Loading and merging SDL schema files.

use std::path::PathBuf;

use graphql_parser::schema::{
    Definition, Document, InputObjectType, Type, TypeDefinition, parse_schema,
};

use super::{BUILTIN_SCALARS, GraphqlSchema, InputFieldDef, InputTypeDef, SchemaError, TypeRef};

impl GraphqlSchema {
    /// Read and merge every file, in order.
    pub fn load(paths: &[PathBuf]) -> Result<Self, SchemaError> {
        let mut merged = Self::default();
        for path in paths {
            let source = std::fs::read_to_string(path).map_err(|error| SchemaError {
                file: Some(path.clone()),
                message: format!("cannot read schema file: {error}"),
            })?;
            let mut parsed = Self::from_sdl(&source).map_err(|mut error| {
                error.file = Some(path.clone());
                error
            })?;
            // Merge errors name both files: the one already merged and this one.
            parsed
                .origins
                .values_mut()
                .for_each(|origin| *origin = Some(path.clone()));
            merged.merge(parsed).map_err(|error| SchemaError {
                file: Some(path.clone()),
                ..error
            })?;
        }
        Ok(merged)
    }

    /// Parse one SDL source.
    pub fn from_sdl(source: &str) -> Result<Self, SchemaError> {
        if source.trim().is_empty() {
            return Ok(Self::default());
        }
        let document: Document<'_, String> = parse_schema(source).map_err(|error| SchemaError {
            file: None,
            message: error.to_string(),
        })?;
        let mut schema = Self::default();
        for definition in document.definitions {
            match definition {
                Definition::TypeDefinition(TypeDefinition::InputObject(input)) => {
                    schema.declare(&input.name)?;
                    let name = input.name.clone();
                    schema.inputs.insert(name, input_type_def(input));
                }
                Definition::TypeDefinition(TypeDefinition::Enum(definition)) => {
                    schema.declare(&definition.name)?;
                    let values = definition
                        .values
                        .into_iter()
                        .map(|value| value.name)
                        .collect();
                    schema.enums.insert(definition.name, values);
                }
                Definition::TypeDefinition(TypeDefinition::Scalar(definition)) => {
                    schema.declare(&definition.name)?;
                    schema.scalars.insert(definition.name);
                }
                Definition::TypeExtension(_) => {
                    return Err(SchemaError {
                        file: None,
                        message:
                            "type extensions are not supported (an `extend` definition was found)"
                                .to_string(),
                    });
                }
                // Object, interface and union types describe outputs; directive
                // definitions and schema blocks carry nothing variable
                // validation needs.
                _ => {}
            }
        }
        Ok(schema)
    }

    /// Merge another schema into this one, rejecting a name declared twice.
    pub fn merge(&mut self, other: Self) -> Result<(), SchemaError> {
        if let Some(name) = other
            .origins
            .keys()
            .find(|name| self.origins.contains_key(*name))
        {
            let origin = |from: &Self| {
                from.origins
                    .get(name)
                    .and_then(|origin| origin.as_ref())
                    .map_or_else(
                        || "an earlier schema".to_string(),
                        |path| path.display().to_string(),
                    )
            };
            return Err(SchemaError {
                file: None,
                message: format!(
                    "duplicate type `{name}` defined in {} and {}",
                    origin(self),
                    origin(&other)
                ),
            });
        }
        self.inputs.extend(other.inputs);
        self.enums.extend(other.enums);
        self.scalars.extend(other.scalars);
        self.origins.extend(other.origins);
        Ok(())
    }

    /// The definition of an input object type.
    #[must_use]
    pub fn input_type(&self, name: &str) -> Option<&InputTypeDef> {
        self.inputs.get(name)
    }

    /// The values of an enum type, in declaration order.
    #[must_use]
    pub fn enum_values(&self, name: &str) -> Option<&[String]> {
        self.enums.get(name).map(Vec::as_slice)
    }

    /// Whether a type name is a scalar — built in or declared in the SDL.
    #[must_use]
    pub fn is_scalar(&self, name: &str) -> bool {
        BUILTIN_SCALARS.contains(&name) || self.scalars.contains(name)
    }

    /// Record a declared type name, rejecting a duplicate within this schema.
    fn declare(&mut self, name: &str) -> Result<(), SchemaError> {
        if self.origins.contains_key(name) && !BUILTIN_SCALARS.contains(&name) {
            return Err(SchemaError {
                file: None,
                message: format!("duplicate type `{name}`"),
            });
        }
        self.origins.insert(name.to_string(), None);
        Ok(())
    }
}

/// Convert a parsed input object into the owned subset.
fn input_type_def(input: InputObjectType<'_, String>) -> InputTypeDef {
    InputTypeDef {
        fields: input
            .fields
            .into_iter()
            .map(|field| InputFieldDef {
                name: field.name,
                ty: type_ref(&field.value_type),
                has_default: field.default_value.is_some(),
            })
            .collect(),
    }
}

/// Convert a parsed type reference.
fn type_ref(ty: &Type<'_, String>) -> TypeRef {
    match ty {
        Type::NamedType(name) => TypeRef::Named(name.clone()),
        Type::ListType(inner) => TypeRef::List(Box::new(type_ref(inner))),
        Type::NonNullType(inner) => TypeRef::NonNull(Box::new(type_ref(inner))),
    }
}
