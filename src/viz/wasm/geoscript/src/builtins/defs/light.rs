use super::prelude::*;
use crate::builtins::*;

pub const DEFS: &[FnDef] = &[
  def("dir_light")
    .imp(imp!(dir_light_impl(def_ix, arg_refs, args, kwargs)))
    .examples(&[ex(50)])
    .sigs(sigs![sig(
      "light",
      "Creates a directional light.\n\nNote: This will not do anything until it is added to the \
       scene via `render`",
      args![
        arg("target", "vec3")
          .default(|| Value::Vec3(DirectionalLight::default().target))
          .doc(
            "Target point that the light is pointing at.  If the light as at the same position as \
             the target, it will point down towards negative Y"
          ),
        arg("color", "int | vec3")
          .default(|| Value::Int(DirectionalLight::default().color as i64))
          .doc(
            "Color of the light in hex format (like 0xffffff) or a linear `vec3` (like `vec3(1., \
             1., 1.)`, clamped to [0, 1])"
          ),
        arg("intensity", "num").default(|| Value::Float(DirectionalLight::default().intensity)),
        arg("cast_shadow", "bool").default(|| Value::Bool(DirectionalLight::default().cast_shadow)),
        arg("shadow_map_size", "map | int")
          .default(|| {
            let shadow_map_size = DirectionalLight::default().shadow_map_size;
            Value::Map(Rc::new(ValueMap::from_iter(
              [
                (
                  "width".to_string(),
                  Value::Int(shadow_map_size.width as i64),
                ),
                (
                  "height".to_string(),
                  Value::Int(shadow_map_size.height as i64),
                ),
              ]
              .into_iter(),
            )))
          })
          .doc(
            "Size of the shadow map.  Allowed keys: `width`, `height`. OR, a single integer value \
             that will be used for both width and height."
          ),
        arg("shadow_map_radius", "num")
          .default(|| Value::Float(DirectionalLight::default().shadow_map_radius))
          .doc("Radius for shadow map filtering"),
        arg("shadow_map_blur_samples", "int")
          .default(|| Value::Int(DirectionalLight::default().shadow_map_blur_samples as i64))
          .doc("Number of samples for shadow map blur"),
        arg("shadow_map_type", "str")
          .default(|| Value::String(
            DirectionalLight::default()
              .shadow_map_type
              .to_str()
              .to_owned()
          ))
          .doc("Allowed values: `vsm`"),
        arg("shadow_map_bias", "num")
          .default(|| Value::Float(DirectionalLight::default().shadow_map_bias)),
        arg("shadow_camera", "map | str | nil")
          .default(|| Value::Nil)
          .doc(
            "Orthographic shadow frustum.  `\"auto\"` or `nil` (the default) fits the frustum and \
             light distance to the scene's bounding box automatically.  Pass a map to set it \
             explicitly.  Allowed keys: `near`, `far`, `left`, `right`, `top`, `bottom`"
          ),
      ]
    ),]),
  def("ambient_light")
    .imp(imp!(ambient_light_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "light",
      "Creates an ambient light.\n\nNote: This will not do anything until it is added to the \
       scene via `render`",
      args![
        arg("color", "int | vec3")
          .default(|| Value::Int(AmbientLight::default().color as i64))
          .doc(
            "Color of the light in hex format (like 0xffffff) or a linear `vec3` (like `vec3(1., \
             1., 1.)`, clamped to [0, 1])"
          ),
        arg("intensity", "num").default(|| Value::Float(AmbientLight::default().intensity)),
      ]
    ),]),
  def("hemisphere_light")
    .imp(imp!(hemisphere_light_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "light",
      "Creates a hemisphere light: a cheap directional ambient that blends `sky_color` (from \
       above) and `ground_color` (from below) by surface normal.\n\nNote: This will not do \
       anything until it is added to the scene via `render`",
      args![
        arg("sky_color", "int | vec3")
          .default(|| Value::Int(HemisphereLight::default().sky_color as i64))
          .doc(
            "Color of the light coming from above (the sky), in hex format (like 0xffffff) or a \
             linear `vec3` (like `vec3(1., 1., 1.)`, clamped to [0, 1])"
          ),
        arg("ground_color", "int | vec3")
          .default(|| Value::Int(HemisphereLight::default().ground_color as i64))
          .doc(
            "Color of the light coming from below (the ground), in hex format (like 0x444444) or \
             a linear `vec3` (like `vec3(0.2, 0.2, 0.2)`, clamped to [0, 1])"
          ),
        arg("intensity", "num").default(|| Value::Float(HemisphereLight::default().intensity)),
      ]
    ),]),
  def("rect_area_light")
    .imp(imp!(rect_area_light_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "light",
      "Creates a rectangular area light (e.g. a softbox or window). The rectangle emits from its \
       local -Z face; position and orientation come from transforms applied via \
       `translate`/`rotate`/etc. Does not cast shadows.\n\nNote: This will not do anything until \
       it is added to the scene via `render`",
      args![
        arg("color", "int | vec3")
          .default(|| Value::Int(RectAreaLight::default().color as i64))
          .doc(
            "Color of the light in hex format (like 0xffffff) or a linear `vec3` (like `vec3(1., \
             1., 1.)`, clamped to [0, 1])"
          ),
        arg("intensity", "num").default(|| Value::Float(RectAreaLight::default().intensity)),
        arg("width", "num")
          .default(|| Value::Float(RectAreaLight::default().width))
          .doc("Width of the emitting rectangle"),
        arg("height", "num")
          .default(|| Value::Float(RectAreaLight::default().height))
          .doc("Height of the emitting rectangle"),
      ]
    ),]),
];
