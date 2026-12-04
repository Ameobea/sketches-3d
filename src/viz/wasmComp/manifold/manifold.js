// This code implements the `-sMODULARIZE` settings by taking the generated
// JS program code (INNER_JS_CODE) and wrapping it in a factory function.

// When targeting node and ES6 we use `await import ..` in the generated code
// so the outer function needs to be marked as async.
async function Module(moduleArg = {}) {
  var Module = moduleArg;
// include: shell.js
// include: minimum_runtime_check.js
// end include: minimum_runtime_check.js
// The Module object: Our interface to the outside world. We import
// and export values on it. There are various ways Module can be used:
// 1. Not defined. We create it here
// 2. A function parameter, function(moduleArg) => Promise<Module>
// 3. pre-run appended it, var Module = {}; ..generated code..
// 4. External script tag defines var Module.
// We need to check if Module already exists (e.g. case 3 above).
// Substitution will be replaced with actual code on later stage of the build,
// this way Closure Compiler will not mangle it (e.g. case 4. above).
// Note that if you want to run closure, and also to use Module
// after the generated code, you will need to define   var Module = {};
// before the code. Then that object will be used in the code, and you
// can continue to use Module afterwards as well.
// Determine the runtime environment we are in. You can customize this by
// setting the ENVIRONMENT setting at compile time (see settings.js).
// Attempt to auto-detect the environment
var ENVIRONMENT_IS_WEB = !!globalThis.window;

var ENVIRONMENT_IS_WORKER = !!globalThis.WorkerGlobalScope;

// N.b. Electron.js environment is simultaneously a NODE-environment, but
// also a web environment.
var ENVIRONMENT_IS_NODE = globalThis.process?.versions?.node && globalThis.process?.type != "renderer";

if (ENVIRONMENT_IS_NODE) {
  // When building an ES module `require` is not normally available.
  // We need to use `createRequire()` to construct the require()` function.
  const {createRequire} = await ((import("node:module")));
  /** @suppress{duplicate} */ var require = createRequire(import.meta.url);
}

// --pre-jses are emitted after the Module integration code, so that they can
// refer to Module (if they choose; they can also define Module)
// include: /home/casey/dream/src/viz/wasm/manifold-build/source/bindings/wasm/bindings.js
// Copyright 2022 The Manifold Authors.
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//      http://www.apache.org/licenses/LICENSE-2.0
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.
var _ManifoldInitialized = false;

Module.setup = function() {
  if (_ManifoldInitialized) return;
  _ManifoldInitialized = true;
  // warmup tbb for emscripten, according to
  // https://github.com/oneapi-src/oneTBB/blob/master/WASM_Support.md#limitations
  Module.initTBB();
  // conversion utilities
  function toVec(vec, list, f = x => x) {
    if (list) {
      for (let x of list) {
        vec.push_back(f(x));
      }
    }
    return vec;
  }
  function fromVec(vec, f = x => x) {
    const result = [];
    const size = vec.size();
    for (let i = 0; i < size; i++) result.push(f(vec.get(i)));
    return result;
  }
  function vec2polygons(vec, f = x => x) {
    const result = [];
    const nPoly = vec.size();
    for (let i = 0; i < nPoly; i++) {
      const v = vec.get(i);
      const nPts = v.size();
      const poly = [];
      for (let j = 0; j < nPts; j++) {
        poly.push(f(v.get(j)));
      }
      result.push(poly);
    }
    return result;
  }
  function polygons2vec(polygons) {
    if (polygons[0].length < 3) {
      polygons = [ polygons ];
    }
    return toVec(new Module.Vector2_vec2, polygons, poly => toVec(new Module.Vector_vec2, poly, p => {
      if (p instanceof Array) return {
        x: p[0],
        y: p[1]
      };
      return p;
    }));
  }
  function disposePolygons(polygonsVec) {
    for (let i = 0; i < polygonsVec.size(); i++) polygonsVec.get(i).delete();
    polygonsVec.delete();
  }
  function vararg2vec2(vec) {
    if (vec[0] instanceof Array) return {
      x: vec[0][0],
      y: vec[0][1]
    };
    if (typeof (vec[0]) == "number") // default to 0
    return {
      x: vec[0] || 0,
      y: vec[1] || 0
    };
    return vec[0];
  }
  function vararg2vec3(vec) {
    if (vec[0] instanceof Array) return {
      x: vec[0][0],
      y: vec[0][1],
      z: vec[0][2]
    };
    if (typeof (vec[0]) == "number") // default to 0
    return {
      x: vec[0] || 0,
      y: vec[1] || 0,
      z: vec[2] || 0
    };
    return vec[0];
  }
  function joinTypeToInt(joinType) {
    return joinType == "Round" ? 1 : joinType == "Miter" ? 2 : joinType == "Bevel" ? 3 : /* Square */ 0;
  }
  // CrossSection methods
  const CrossSectionCtor = Module.CrossSection;
  function cross(polygons) {
    if (polygons instanceof CrossSectionCtor) {
      return polygons;
    } else {
      const polygonsVec = polygons2vec(polygons);
      const cs = new CrossSectionCtor(polygonsVec);
      disposePolygons(polygonsVec);
      return cs;
    }
  }
  Module.CrossSection.prototype.translate = function(...vec) {
    return this._Translate(vararg2vec2(vec));
  };
  Module.CrossSection.prototype.scale = function(vec) {
    // if only one factor provided, scale both x and y with it
    if (typeof vec == "number") {
      return this._Scale({
        x: vec,
        y: vec
      });
    }
    return this._Scale(vararg2vec2([ vec ]));
  };
  Module.CrossSection.prototype.mirror = function(vec) {
    return this._Mirror(vararg2vec2([ vec ]));
  };
  Module.CrossSection.prototype.warp = function(func) {
    const wasmFuncPtr = addFunction(function(vec2Ptr) {
      const x = getValue(vec2Ptr, "double");
      const y = getValue(vec2Ptr + 8, "double");
      const vert = [ x, y ];
      func(vert);
      setValue(vec2Ptr, vert[0], "double");
      setValue(vec2Ptr + 8, vert[1], "double");
    }, "vi");
    const out = this._Warp(wasmFuncPtr);
    removeFunction(wasmFuncPtr);
    return out;
  };
  Module.CrossSection.prototype.decompose = function() {
    const vec = this._Decompose();
    const result = fromVec(vec);
    vec.delete();
    return result;
  };
  Module.CrossSection.prototype.bounds = function() {
    const result = this._Bounds();
    return {
      min: [ "x", "y" ].map(f => result.min[f]),
      max: [ "x", "y" ].map(f => result.max[f])
    };
  };
  Module.CrossSection.prototype.offset = function(delta, joinType = "Round", miterLimit = 2, circularSegments = 0) {
    return this._Offset(delta, joinTypeToInt(joinType), miterLimit, circularSegments);
  };
  Module.CrossSection.prototype.simplify = function(tolerance = 0) {
    return this._Simplify(tolerance);
  };
  Module.CrossSection.prototype.extrude = function(height, nDivisions = 0, twistDegrees = 0, scaleTop = [ 1, 1 ], center = false) {
    scaleTop = vararg2vec2([ scaleTop ]);
    const man = Module._Extrude(this._ToPolygons(), height, nDivisions, twistDegrees, scaleTop);
    return (center ? man.translate([ 0, 0, -height / 2 ]) : man);
  };
  Module.CrossSection.prototype.revolve = function(circularSegments = 0, revolveDegrees = 360) {
    return Module._Revolve(this._ToPolygons(), circularSegments, revolveDegrees);
  };
  Module.CrossSection.prototype.add = function(other) {
    return this._add(cross(other));
  };
  Module.CrossSection.prototype.subtract = function(other) {
    return this._subtract(cross(other));
  };
  Module.CrossSection.prototype.intersect = function(other) {
    return this._intersect(cross(other));
  };
  Module.CrossSection.prototype.toPolygons = function() {
    const vec = this._ToPolygons();
    const result = vec2polygons(vec, v => [ v.x, v.y ]);
    vec.delete();
    return result;
  };
  // Manifold methods
  Module.Manifold.prototype.warp = function(func) {
    const wasmFuncPtr = addFunction(function(vec3Ptr) {
      const x = getValue(vec3Ptr, "double");
      const y = getValue(vec3Ptr + 8, "double");
      const z = getValue(vec3Ptr + 16, "double");
      const vert = [ x, y, z ];
      func(vert);
      setValue(vec3Ptr, vert[0], "double");
      setValue(vec3Ptr + 8, vert[1], "double");
      setValue(vec3Ptr + 16, vert[2], "double");
    }, "vi");
    const out = this._Warp(wasmFuncPtr);
    removeFunction(wasmFuncPtr);
    const status = out.status();
    if (status !== "NoError") {
      throw new Module.ManifoldError(status);
    }
    return out;
  };
  Module.Manifold.prototype.warpBatch = function(func) {
    const wasmFuncPtr = addFunction(function(ptr, count) {
      const heapF64 = Module.HEAPF64 ?? HEAPF64;
      if (!heapF64) {
        throw new Error("WASM heap is not initialized (HEAPF64 unavailable)");
      }
      const verts = new Float64Array(heapF64.buffer, ptr, count * 3);
      func(verts, count);
    }, "vii");
    const out = this._WarpBatch(wasmFuncPtr);
    removeFunction(wasmFuncPtr);
    const status = out.status();
    if (status !== "NoError") {
      throw new Module.ManifoldError(status);
    }
    return out;
  };
  Module.Manifold.prototype.calculateNormals = function(normalIdx = 0, minSharpAngle = 52.5) {
    return this._CalculateNormals(normalIdx, minSharpAngle);
  };
  Module.Manifold.prototype.smoothByNormals = function(normalIdx = 0) {
    return this._SmoothByNormals(normalIdx);
  };
  Module.Manifold.prototype.setProperties = function(numProp, func) {
    const oldNumProp = this.numProp();
    const wasmFuncPtr = addFunction(function(newPtr, vec3Ptr, oldPtr) {
      const newProp = [];
      for (let i = 0; i < numProp; ++i) {
        newProp[i] = getValue(newPtr + 8 * i, "double");
      }
      const pos = [];
      for (let i = 0; i < 3; ++i) {
        pos[i] = getValue(vec3Ptr + 8 * i, "double");
      }
      const oldProp = [];
      for (let i = 0; i < oldNumProp; ++i) {
        oldProp[i] = getValue(oldPtr + 8 * i, "double");
      }
      func(newProp, pos, oldProp);
      for (let i = 0; i < numProp; ++i) {
        setValue(newPtr + 8 * i, newProp[i], "double");
      }
    }, "viii");
    const out = this._SetProperties(numProp, wasmFuncPtr);
    removeFunction(wasmFuncPtr);
    return out;
  };
  Module.Manifold.prototype.translate = function(...vec) {
    return this._Translate(vararg2vec3(vec));
  };
  Module.Manifold.prototype.rotate = function(xOrVec, y, z) {
    if (Array.isArray(xOrVec)) {
      return this._Rotate(...xOrVec);
    } else {
      return this._Rotate(xOrVec, y || 0, z || 0);
    }
  };
  Module.Manifold.prototype.scale = function(vec) {
    // if only one factor provided, scale all three dimensions (xyz) with it
    if (typeof vec == "number") {
      return this._Scale({
        x: vec,
        y: vec,
        z: vec
      });
    }
    return this._Scale(vararg2vec3([ vec ]));
  };
  Module.Manifold.prototype.mirror = function(vec) {
    return this._Mirror(vararg2vec3([ vec ]));
  };
  Module.Manifold.prototype.trimByPlane = function(normal, offset = 0) {
    return this._TrimByPlane(vararg2vec3([ normal ]), offset);
  };
  Module.Manifold.prototype.slice = function(height = 0) {
    const polygonsVec = this._Slice(height);
    const result = new CrossSectionCtor(polygonsVec);
    disposePolygons(polygonsVec);
    return result;
  };
  Module.Manifold.prototype.project = function() {
    const polygonsVec = this._Project();
    const result = new CrossSectionCtor(polygonsVec);
    disposePolygons(polygonsVec);
    return result;
  };
  Module.Manifold.prototype.windingNumber = function(points) {
    const inVec = new Module.Vector_vec3;
    for (const p of points) inVec.push_back(vararg2vec3([ p ]));
    const outVec = this._WindingNumber(inVec);
    inVec.delete();
    const result = fromVec(outVec);
    outVec.delete();
    return result;
  };
  Module.Manifold.prototype.rayCast = function(origin, endpoint) {
    const vec = this._RayCast(vararg2vec3([ origin ]), vararg2vec3([ endpoint ]));
    const result = fromVec(vec, hit => (({
      faceID: hit.faceID,
      distance: hit.distance,
      position: [ "x", "y", "z" ].map(f => hit.position[f]),
      normal: [ "x", "y", "z" ].map(f => hit.normal[f])
    })));
    vec.delete();
    return result;
  };
  Module.Manifold.prototype.split = function(manifold) {
    const vec = this._Split(manifold);
    const result = fromVec(vec);
    vec.delete();
    return result;
  };
  Module.Manifold.prototype.splitByPlane = function(normal, offset = 0) {
    const vec = this._SplitByPlane(vararg2vec3([ normal ]), offset);
    const result = fromVec(vec);
    vec.delete();
    return result;
  };
  Module.Manifold.prototype.decompose = function() {
    const vec = this._Decompose();
    const result = fromVec(vec);
    vec.delete();
    return result;
  };
  Module.Manifold.prototype.boundingBox = function() {
    const result = this._boundingBox();
    return {
      min: [ "x", "y", "z" ].map(f => result.min[f]),
      max: [ "x", "y", "z" ].map(f => result.max[f])
    };
  };
  Module.Manifold.prototype.simplify = function(tolerance = 0) {
    return this._Simplify(tolerance);
  };
  class Mesh {
    constructor({numProp = 3, triVerts = new Uint32Array, vertProperties = new Float32Array, mergeFromVert, mergeToVert, runIndex, runOriginalID, faceID, halfedgeTangent, runTransform, runFlags, tolerance = 0} = {}) {
      this.numProp = numProp;
      this.triVerts = triVerts;
      this.vertProperties = vertProperties;
      this.mergeFromVert = mergeFromVert;
      this.mergeToVert = mergeToVert;
      this.runIndex = runIndex;
      this.runOriginalID = runOriginalID;
      this.faceID = faceID;
      this.halfedgeTangent = halfedgeTangent;
      this.runTransform = runTransform;
      this.runFlags = runFlags;
      this.tolerance = tolerance;
    }
    get numTri() {
      return this.triVerts.length / 3;
    }
    get numVert() {
      return this.vertProperties.length / this.numProp;
    }
    get numRun() {
      return this.runOriginalID.length;
    }
    merge() {
      const {changed, mesh} = Module._Merge(this);
      Object.assign(this, {
        ...mesh
      });
      return changed;
    }
    verts(tri) {
      return this.triVerts.subarray(3 * tri, 3 * (tri + 1));
    }
    position(vert) {
      return this.vertProperties.subarray(this.numProp * vert, this.numProp * vert + 3);
    }
    extras(vert) {
      return this.vertProperties.subarray(this.numProp * vert + 3, this.numProp * (vert + 1));
    }
    tangent(halfedge) {
      return this.halfedgeTangent.subarray(4 * halfedge, 4 * (halfedge + 1));
    }
    transform(run) {
      const mat4 = new Array(16);
      for (const col of [ 0, 1, 2, 3 ]) {
        for (const row of [ 0, 1, 2 ]) {
          mat4[4 * col + row] = this.runTransform[12 * run + 3 * col + row];
        }
      }
      mat4[15] = 1;
      return mat4;
    }
    backside(run) {
      return this.runFlags != null && run < this.runFlags.length && (this.runFlags[run] & 1) !== 0;
    }
    hasNormals(run) {
      return this.runFlags != null && run < this.runFlags.length && (this.runFlags[run] & 2) !== 0;
    }
  }
  Module.Mesh = Mesh;
  Module.Manifold.prototype.getMesh = function(normalIdx = -1) {
    return new Mesh(this._GetMeshJS(normalIdx));
  };
  Module.ManifoldError = function ManifoldError(code, ...args) {
    let message = "Unknown error";
    switch (code) {
     case "NonFiniteVertex":
      message = "Non-finite vertex";
      break;

     case "NotManifold":
      message = "Not manifold";
      break;

     case "VertexOutOfBounds":
      message = "Vertex index out of bounds";
      break;

     case "PropertiesWrongLength":
      message = "Properties have wrong length";
      break;

     case "MissingPositionProperties":
      message = "Less than three properties";
      break;

     case "MergeVectorsDifferentLengths":
      message = "Merge vectors have different lengths";
      break;

     case "MergeIndexOutOfBounds":
      message = "Merge index out of bounds";
      break;

     case "TransformWrongLength":
      message = "Transform vector has wrong length";
      break;

     case "RunIndexWrongLength":
      message = "Run index vector has wrong length";
      break;

     case "FaceIDWrongLength":
      message = "Face ID vector has wrong length";
      break;

     case "InvalidConstruction":
      message = "Manifold constructed with invalid parameters";
      break;

     case "ResultTooLarge":
      message = "Result exceeds maximum size";
      break;

     case "InvalidTangents":
      message = "Invalid halfedge tangents";
      break;
    }
    const base = Error.apply(this, [ message, ...args ]);
    base.name = this.name = "ManifoldError";
    this.message = base.message;
    this.stack = base.stack;
    this.code = code;
  };
  Module.ManifoldError.prototype = Object.create(Error.prototype, {
    constructor: {
      value: Module.ManifoldError,
      writable: true,
      configurable: true
    }
  });
  // CrossSection Constructors
  Module.CrossSection = function(polygons) {
    const polygonsVec = polygons2vec(polygons);
    const cs = new CrossSectionCtor(polygonsVec);
    disposePolygons(polygonsVec);
    return cs;
  };
  Module.CrossSection.ofPolygons = function(polygons) {
    return new Module.CrossSection(polygons);
  };
  Module.CrossSection.evenOdd = function(polygons) {
    const polygonsVec = polygons2vec(polygons);
    const cs = Module._EvenOdd(polygonsVec);
    disposePolygons(polygonsVec);
    return cs;
  };
  Module.CrossSection.square = function(...args) {
    let size = undefined;
    if (args.length == 0) size = {
      x: 1,
      y: 1
    }; else if (typeof args[0] == "number") size = {
      x: args[0],
      y: args[0]
    }; else size = vararg2vec2(args);
    const center = args[1] || false;
    return Module._Square(size, center);
  };
  Module.CrossSection.circle = function(radius, circularSegments = 0) {
    return Module._Circle(radius, circularSegments);
  };
  // allows args to be either CrossSection or polygons (constructed with
  // Positive fill)
  function crossSectionBatchbool(name) {
    return function(...args) {
      if (args.length == 1) args = args[0];
      const v = new Module.Vector_crossSection;
      for (const cs of args) v.push_back(cross(cs));
      const result = Module["_crossSection" + name](v);
      v.delete();
      return result;
    };
  }
  Module.CrossSection.union = crossSectionBatchbool("UnionN");
  Module.CrossSection.difference = crossSectionBatchbool("DifferenceN");
  Module.CrossSection.intersection = crossSectionBatchbool("IntersectionN");
  function pushVec2(vec, ps) {
    toVec(vec, ps, p => {
      if (p instanceof Array) return {
        x: p[0],
        y: p[1]
      };
      return p;
    });
  }
  Module.CrossSection.hull = function(...args) {
    if (args.length == 1) args = args[0];
    let pts = new Module.Vector_vec2;
    for (const cs of args) {
      if (cs instanceof CrossSectionCtor) {
        Module._crossSectionCollectVertices(pts, cs);
      } else if (cs instanceof Array && cs.length == 2 && typeof cs[0] == "number") {
        pts.push_back({
          x: cs[0],
          y: cs[1]
        });
      } else if (cs.x) {
        pts.push_back(cs);
      } else {
        const wrap = ((cs[0].length == 2 && typeof cs[0][0] == "number") || cs[0].x);
        const polys = wrap ? [ cs ] : cs;
        for (const poly of polys) pushVec2(pts, poly);
      }
    }
    const result = Module._crossSectionHullPoints(pts);
    pts.delete();
    return result;
  };
  Module.CrossSection.prototype = Object.create(CrossSectionCtor.prototype);
  // Because the constructor and prototype are being replaced, instanceof will
  // not work as desired unless we refer back to the original like this
  Object.defineProperty(Module.CrossSection, Symbol.hasInstance, {
    get: () => t => (t instanceof CrossSectionCtor)
  });
  // Manifold Constructors
  const ManifoldCtor = Module.Manifold;
  Module.Manifold = function(mesh) {
    const manifold = new ManifoldCtor(mesh);
    const status = manifold.status();
    if (status !== "NoError") {
      throw new Module.ManifoldError(status);
    }
    return manifold;
  };
  Module.Manifold.ofMesh = function(mesh) {
    return new Module.Manifold(mesh);
  };
  Module.Manifold.tetrahedron = function() {
    return Module._Tetrahedron();
  };
  Module.Manifold.cube = function(...args) {
    let size = undefined;
    if (args.length == 0) size = {
      x: 1,
      y: 1,
      z: 1
    }; else if (typeof args[0] == "number") size = {
      x: args[0],
      y: args[0],
      z: args[0]
    }; else size = vararg2vec3(args);
    const center = args[1] || false;
    return Module._Cube(size, center);
  };
  Module.Manifold.cylinder = function(height, radiusLow, radiusHigh = -1, circularSegments = 0, center = false) {
    return Module._Cylinder(height, radiusLow, radiusHigh, circularSegments, center);
  };
  Module.Manifold.sphere = function(radius, circularSegments = 0) {
    return Module._Sphere(radius, circularSegments);
  };
  Module.Manifold.extrude = function(polygons, height, nDivisions = 0, twistDegrees = 0, scaleTop = [ 1, 1 ], center = false) {
    const cs = (polygons instanceof CrossSectionCtor) ? polygons : Module.CrossSection(polygons);
    return cs.extrude(height, nDivisions, twistDegrees, scaleTop, center);
  };
  Module.Manifold.revolve = function(polygons, circularSegments = 0, revolveDegrees = 360) {
    const cs = (polygons instanceof CrossSectionCtor) ? polygons : Module.CrossSection(polygons);
    return cs.revolve(circularSegments, revolveDegrees);
  };
  Module.Manifold.reserveIDs = function(n) {
    return Module._ReserveIDs(n);
  };
  function manifoldBatchbool(name) {
    return function(...args) {
      if (args.length == 1) args = args[0];
      const v = new Module.Vector_manifold;
      for (const m of args) v.push_back(m);
      const result = Module["_manifold" + name + "N"](v);
      v.delete();
      return result;
    };
  }
  Module.Manifold.union = manifoldBatchbool("Union");
  // Aliasing compose to union.
  // Native compose has some issues, and is deprecated.
  Module.Manifold.compose = Module.Manifold.union;
  Module.Manifold.difference = manifoldBatchbool("Difference");
  Module.Manifold.intersection = manifoldBatchbool("Intersection");
  Module.Manifold.levelSet = function(sdf, bounds, edgeLength, level = 0, tolerance = -1) {
    const bounds2 = {
      min: {
        x: bounds.min[0],
        y: bounds.min[1],
        z: bounds.min[2]
      },
      max: {
        x: bounds.max[0],
        y: bounds.max[1],
        z: bounds.max[2]
      }
    };
    const wasmFuncPtr = addFunction(function(vec3Ptr) {
      const x = getValue(vec3Ptr, "double");
      const y = getValue(vec3Ptr + 8, "double");
      const z = getValue(vec3Ptr + 16, "double");
      const vert = [ x, y, z ];
      return sdf(vert);
    }, "di");
    const out = Module._LevelSet(wasmFuncPtr, bounds2, edgeLength, level, tolerance);
    removeFunction(wasmFuncPtr);
    return out;
  };
  // ctx-aware static factories: mirror Manifold.ofMesh / levelSet but
  // run under this ExecutionContext so progress/cancellation are observed.
  Module.ExecutionContext.prototype.fromMesh = function(mesh) {
    return this._FromMesh(mesh);
  };
  Module.ExecutionContext.prototype.levelSet = function(sdf, bounds, edgeLength, level = 0, tolerance = -1) {
    const bounds2 = {
      min: {
        x: bounds.min[0],
        y: bounds.min[1],
        z: bounds.min[2]
      },
      max: {
        x: bounds.max[0],
        y: bounds.max[1],
        z: bounds.max[2]
      }
    };
    const wasmFuncPtr = addFunction(function(vec3Ptr) {
      const x = getValue(vec3Ptr, "double");
      const y = getValue(vec3Ptr + 8, "double");
      const z = getValue(vec3Ptr + 16, "double");
      const vert = [ x, y, z ];
      return sdf(vert);
    }, "di");
    const out = this._LevelSet(wasmFuncPtr, bounds2, edgeLength, level, tolerance);
    removeFunction(wasmFuncPtr);
    return out;
  };
  function pushVec3(vec, ps) {
    toVec(vec, ps, p => {
      if (p instanceof Array) return {
        x: p[0],
        y: p[1],
        z: p[2]
      };
      return p;
    });
  }
  Module.Manifold.hull = function(...args) {
    if (args.length == 1) args = args[0];
    let pts = new Module.Vector_vec3;
    for (const m of args) {
      if (m instanceof ManifoldCtor) {
        Module._manifoldCollectVertices(pts, m);
      } else if (m instanceof Array && m.length == 3 && typeof m[0] == "number") {
        pts.push_back({
          x: m[0],
          y: m[1],
          z: m[2]
        });
      } else if (m.x) {
        pts.push_back(m);
      } else {
        pushVec3(pts, m);
      }
    }
    const result = Module._manifoldHullPoints(pts);
    pts.delete();
    return result;
  };
  Module.Manifold.prototype = Object.create(ManifoldCtor.prototype);
  // Because the constructor and prototype are being replaced, instanceof will
  // not work as desired unless we refer back to the original like this
  Object.defineProperty(Module.Manifold, Symbol.hasInstance, {
    get: () => t => (t instanceof ManifoldCtor)
  });
  // Top-level functions
  Module.triangulate = function(polygons, epsilon = -1, allowConvex = true) {
    const polygonsVec = polygons2vec(polygons);
    const result = fromVec(Module._Triangulate(polygonsVec, epsilon, allowConvex), x => [ x[0], x[1], x[2] ]);
    disposePolygons(polygonsVec);
    return result;
  };
};

// end include: /home/casey/dream/src/viz/wasm/manifold-build/source/bindings/wasm/bindings.js
var programArgs = [];

var thisProgram = "./this.program";

var quit_ = (status, toThrow) => {
  throw toThrow;
};

var _scriptName = import.meta.url;

// `/` should be present at the end if `scriptDirectory` is not empty
var scriptDirectory = "";

function locateFile(path) {
  if (Module["locateFile"]) {
    return Module["locateFile"](path, scriptDirectory);
  }
  return scriptDirectory + path;
}

// Hooks that are implemented differently in different runtime environments.
var readAsync, readBinary;

if (ENVIRONMENT_IS_NODE) {
  // These modules will usually be used on Node.js. Load them eagerly to avoid
  // the complexity of lazy-loading.
  var fs = require("node:fs");
  if (_scriptName.startsWith("file:")) {
    scriptDirectory = require("node:path").dirname(require("node:url").fileURLToPath(_scriptName)) + "/";
  }
  // include: node_shell_read.js
  readBinary = filename => {
    // We need to re-wrap `file://` strings to URLs.
    filename = isFileURI(filename) ? new URL(filename) : filename;
    var ret = fs.readFileSync(filename);
    return ret;
  };
  readAsync = async (filename, binary = true) => {
    // See the comment in the `readBinary` function.
    filename = isFileURI(filename) ? new URL(filename) : filename;
    var ret = fs.readFileSync(filename, binary ? undefined : "utf8");
    return ret;
  };
  // end include: node_shell_read.js
  if (process.argv.length > 1) {
    thisProgram = process.argv[1].replace(/\\/g, "/");
  }
  programArgs = process.argv.slice(2);
  quit_ = (status, toThrow) => {
    process.exitCode = status;
    throw toThrow;
  };
} else // Note that this includes Node.js workers when relevant (pthreads is enabled).
// Node.js workers are detected as a combination of ENVIRONMENT_IS_WORKER and
// ENVIRONMENT_IS_NODE.
if (ENVIRONMENT_IS_WEB || ENVIRONMENT_IS_WORKER) {
  try {
    scriptDirectory = new URL(".", _scriptName).href;
  } catch {}
  {
    // include: web_or_worker_shell_read.js
    if (ENVIRONMENT_IS_WORKER) {
      readBinary = url => {
        var xhr = new XMLHttpRequest;
        xhr.open("GET", url, false);
        xhr.responseType = "arraybuffer";
        xhr.send(null);
        return new Uint8Array(/** @type{!ArrayBuffer} */ (xhr.response));
      };
    }
    readAsync = async url => {
      // Fetch has some additional restrictions over XHR, like it can't be used on a file:// url.
      // See https://github.com/github/fetch/pull/92#issuecomment-140665932
      // Cordova or Electron apps are typically loaded from a file:// url.
      // So use XHR on webview if URL is a file URL.
      if (isFileURI(url)) {
        return new Promise((resolve, reject) => {
          var xhr = new XMLHttpRequest;
          xhr.open("GET", url, true);
          xhr.responseType = "arraybuffer";
          xhr.onload = () => {
            if (xhr.status == 200 || (xhr.status == 0 && xhr.response)) {
              // file URLs can return 0
              resolve(xhr.response);
              return;
            }
            reject(xhr.status);
          };
          xhr.onerror = reject;
          xhr.send(null);
        });
      }
      var response = await fetch(url, {
        credentials: "same-origin"
      });
      if (response.ok) {
        return response.arrayBuffer();
      }
      throw new Error(response.status + " : " + response.url);
    };
  }
} else {}

var out = console.log.bind(console);

var err = console.error.bind(console);

// end include: shell.js
// include: preamble.js
// === Preamble library stuff ===
// Documentation for the public APIs defined in this file must be updated in:
//    site/source/docs/api_reference/preamble.js.rst
// A prebuilt local version of the documentation is available at:
//    site/build/text/docs/api_reference/preamble.js.txt
// You can also build docs locally as HTML or other formats in site/
// An online HTML version (which may be of a different version of Emscripten)
//    is up at http://kripken.github.io/emscripten-site/docs/api_reference/preamble.js.html
var wasmBinary;

// Wasm globals
//========================================
// Runtime essentials
//========================================
// whether we are quitting the application. no code should run after this.
// set in exit() and abort()
var ABORT = false;

/**
 * Indicates whether filename is delivered via file protocol (as opposed to http/https)
 * @noinline
 */ var isFileURI = filename => filename.startsWith("file://");

// include: runtime_common.js
// include: runtime_exceptions.js
// end include: runtime_exceptions.js
// include: runtime_debug.js
// end include: runtime_debug.js
// Memory management
var runtimeInitialized = false;

// When ALLOW_MEMORY_GROWTH is enabled, the conversion from Wasm
// memory to ArrayBuffer requires some additional logic.
function getMemoryBuffer() {
  return wasmMemory.buffer;
}

function updateMemoryViews() {
  // If we already have a heap that is resizeable/growable buffer we don't
  // need to do anything in updateMemoryViews.
  if (HEAP8?.buffer?.resizable) return;
  var b = getMemoryBuffer();
  HEAP8 = new Int8Array(b);
  HEAP16 = new Int16Array(b);
  HEAPU8 = new Uint8Array(b);
  HEAPU16 = new Uint16Array(b);
  HEAP32 = new Int32Array(b);
  HEAPU32 = new Uint32Array(b);
  HEAPF32 = new Float32Array(b);
  HEAPF64 = new Float64Array(b);
  HEAP64 = new BigInt64Array(b);
  HEAPU64 = new BigUint64Array(b);
}

// include: memoryprofiler.js
// end include: memoryprofiler.js
// end include: runtime_common.js
function preRun() {
  var preRun = Module["preRun"];
  if (preRun) {
    if (typeof preRun === "function") preRun = [ preRun ];
    onPreRuns.push(...preRun);
  }
  // Begin ATPRERUNS hooks
  callRuntimeCallbacks(onPreRuns);
}

function initRuntime() {
  runtimeInitialized = true;
  // No ATINITS hooks
  wasmExports["J"]();
}

function postRun() {
  var postRun = Module["postRun"];
  if (postRun) {
    if (typeof postRun === "function") postRun = [ postRun ];
    onPostRuns.push(...postRun);
  }
  // Begin ATPOSTRUNS hooks
  callRuntimeCallbacks(onPostRuns);
}

/**
 * @param {string|number=} what
 */ function abort(what) {
  Module["onAbort"]?.(what);
  what = `Aborted(${what})`;
  // TODO(sbc): Should we remove printing and leave it up to whoever
  // catches the exception?
  err(what);
  ABORT = true;
  what += ". Build with -sASSERTIONS for more info.";
  // Use a wasm runtime error, because a JS error might be seen as a foreign
  // exception, which means we'd run destructors on it. We need the error to
  // simply make the program stop.
  // FIXME This approach does not work in Wasm EH because it currently does not assume
  // all RuntimeErrors are from traps; it decides whether a RuntimeError is from
  // a trap or not based on a hidden field within the object. So at the moment
  // we don't have a way of throwing a wasm trap from JS. TODO Make a JS API that
  // allows this in the wasm spec.
  // See above, in the meantime, we resort to wasm code for trapping.
  // In case abort() is called before the module is initialized, wasmExports
  // and its exported '__trap' function is not available, in which case we throw
  // a RuntimeError.
  // We trap instead of throwing RuntimeError to prevent infinite-looping in
  // Wasm EH code (because RuntimeError is considered as a foreign exception and
  // caught by 'catch_all'), but in case throwing RuntimeError is fine because
  // the module has not even been instantiated, even less running.
  if (runtimeInitialized) {
    ___trap();
  }
  throw new WebAssembly.RuntimeError(what);
}

var wasmBinaryFile;

function findWasmBinary() {
  if (Module["locateFile"]) {
    return locateFile("manifold.wasm");
  }
  // Use bundler-friendly `new URL(..., import.meta.url)` pattern; works in browsers too.
  return new URL("manifold.wasm", import.meta.url).href;
}

function getBinarySync(file) {
  if (readBinary) {
    return readBinary(file);
  }
  // Throwing a plain string here, even though it not normally advisable since
  // this gets turning into an `abort` in instantiateArrayBuffer.
  throw "both async and sync fetching of the wasm failed";
}

async function getWasmBinary(binaryFile) {
  // If we don't have the binary yet, load it asynchronously using readAsync.
  if (!wasmBinary) {
    // Fetch the binary using readAsync
    try {
      // Await so a rejection is caught and falls back to getBinarySync.
      return await readAsync(binaryFile);
    } catch {}
  }
  // Otherwise, getBinarySync should be able to get it synchronously
  return getBinarySync(binaryFile);
}

async function instantiateArrayBuffer(binaryFile, imports) {
  try {
    var binary = await getWasmBinary(binaryFile);
    var instance = await WebAssembly.instantiate(binary, imports);
    return instance;
  } catch (reason) {
    err(`failed to asynchronously prepare wasm: ${reason}`);
    abort(reason);
  }
}

async function instantiateAsync(binary, binaryFile, imports) {
  if (!binary && !isFileURI(binaryFile) && !ENVIRONMENT_IS_NODE) {
    try {
      var response = fetch(binaryFile, {
        credentials: "same-origin"
      });
      var instantiationResult = await WebAssembly.instantiateStreaming(response, imports);
      return instantiationResult;
    } catch (reason) {
      // We expect the most common failure cause to be a bad MIME type for the binary,
      // in which case falling back to ArrayBuffer instantiation should work.
      err(`wasm streaming compile failed: ${reason}`);
      err("falling back to ArrayBuffer instantiation");
    }
  }
  return instantiateArrayBuffer(binaryFile, imports);
}

function getWasmImports() {
  // prepare imports
  var imports = {
    "a": wasmImports
  };
  return imports;
}

// Create the wasm instance.
// Receives the wasm imports, returns the exports.
async function createWasm() {
  // Load the wasm module and create an instance of using native support in the JS engine.
  // handle a generated wasm instance, receiving its exports and
  // performing other necessary setup
  function receiveInstance(instance) {
    wasmExports = instance.exports;
    wasmExports = applySignatureConversions(wasmExports);
    assignWasmExports(wasmExports);
    updateMemoryViews();
    return wasmExports;
  }
  // Prefer streaming instantiation if available.
  function receiveInstantiationResult(result) {
    // 'result' is a ResultObject object which has both the module and instance.
    // receiveInstance() will swap in the exports (to Module.asm) so they can be called
    // TODO: Due to Closure regression https://github.com/google/closure-compiler/issues/3193, the above line no longer optimizes out down to the following line.
    // When the regression is fixed, can restore the above PTHREADS-enabled path.
    return receiveInstance(result["instance"]);
  }
  var info = getWasmImports();
  // User shell pages can write their own Module.instantiateWasm = function(imports, successCallback) callback
  // to manually instantiate the Wasm module themselves. This allows pages to
  // run the instantiation parallel to any other async startup actions they are
  // performing.
  // Also pthreads and wasm workers initialize the wasm instance through this
  // path.
  var instantiateWasm = Module["instantiateWasm"];
  if (instantiateWasm) {
    return new Promise(resolve => {
      instantiateWasm(info, inst => resolve(receiveInstance(inst)));
    });
  }
  wasmBinaryFile ??= findWasmBinary();
  var result = await instantiateAsync(wasmBinary, wasmBinaryFile, info);
  var exports = receiveInstantiationResult(result);
  return exports;
}

// end include: preamble.js
// Begin JS library code
class ExitStatus {
  name="ExitStatus";
  constructor(status) {
    this.message = `Program terminated with exit(${status})`;
    this.status = status;
  }
}

/** @type {!Int8Array} */ var HEAP8;

var callRuntimeCallbacks = callbacks => {
  while (callbacks.length > 0) {
    // Pass the module as the first argument.
    callbacks.shift()(Module);
  }
};

var onPostRuns = [];

var onPreRuns = [];

var noExitRuntime = true;

var __abort_js = () => abort("");

/** @type {!Uint32Array} */ var HEAPU32;

/** @suppress {globalThis} */ function readPointer(pointer) {
  return this.fromWireType(HEAPU32[((pointer) >>> 2) >>> 0]);
}

var runDestructors = destructors => {
  while (destructors.length) {
    var ptr = destructors.pop();
    var del = destructors.pop();
    del(ptr);
  }
};

var stackAlloc = sz => __emscripten_stack_alloc(sz);

var structRegistrations = {};

var awaitingDependencies = {};

var registeredTypes = {};

class BindingError extends Error {
  constructor(message) {
    super(message);
    this.name = "BindingError";
  }
}

var throwBindingError = message => {
  throw new BindingError(message);
};

var typeDependencies = {};

/** @param {Object=} options */ function sharedRegisterType(typeID, registeredInstance, options = {}) {
  var name = registeredInstance.name;
  if (!typeID) {
    throwBindingError(`type "${name}" must have a positive integer typeid pointer`);
  }
  if (registeredTypes[typeID]) {
    if (options.ignoreDuplicateRegistrations) {
      return;
    } else {
      throwBindingError(`Cannot register type '${name}' twice`);
    }
  }
  registeredTypes[typeID] = registeredInstance;
  delete typeDependencies[typeID];
  if (awaitingDependencies[typeID]) {
    var callbacks = awaitingDependencies[typeID];
    delete awaitingDependencies[typeID];
    callbacks.forEach(cb => cb());
  }
}

/** @param {Object=} options */ function registerType(typeID, registeredInstance, options = {}) {
  return sharedRegisterType(typeID, registeredInstance, options);
}

class InternalError extends Error {
  constructor(message) {
    super(message);
    this.name = "InternalError";
  }
}

var throwInternalError = message => {
  throw new InternalError(message);
};

var whenDependentTypesAreResolved = (myTypes, dependentTypes, getTypeConverters) => {
  myTypes.forEach(type => typeDependencies[type] = dependentTypes);
  function onComplete(typeConverters) {
    var myTypeConverters = getTypeConverters(typeConverters);
    if (myTypeConverters.length !== myTypes.length) {
      throwInternalError("Mismatched type converter count");
    }
    for (var i = 0; i < myTypes.length; ++i) {
      registerType(myTypes[i], myTypeConverters[i]);
    }
  }
  var typeConverters = new Array(dependentTypes.length);
  var unregisteredTypes = [];
  var registered = 0;
  for (let [i, dt] of dependentTypes.entries()) {
    if (registeredTypes[dt]) {
      typeConverters[i] = registeredTypes[dt];
    } else {
      unregisteredTypes.push(dt);
      (awaitingDependencies[dt] ??= []).push(() => {
        typeConverters[i] = registeredTypes[dt];
        ++registered;
        if (registered === unregisteredTypes.length) {
          onComplete(typeConverters);
        }
      });
    }
  }
  if (0 === unregisteredTypes.length) {
    onComplete(typeConverters);
  }
};

/** @type {!Uint8Array} */ var HEAPU8;

var zeroMemory = (ptr, size) => HEAPU8.fill(0, ptr, ptr + size);

function __embind_finalize_value_object(structTypeID) {
  structTypeID >>>= 0;
  var reg = structRegistrations[structTypeID];
  delete structRegistrations[structTypeID];
  var rawConstructor = reg.rawConstructor;
  var rawDestructor = reg.rawDestructor;
  var valueSize = reg.valueSize;
  var isTrivial = reg.isTrivial;
  var fieldRecords = reg.fields;
  var fieldTypeIDs = fieldRecords.map(field => field.getterReturnTypeID).concat(fieldRecords.map(field => field.setterArgumentTypeID));
  whenDependentTypesAreResolved([ structTypeID ], fieldTypeIDs, fieldTypes => {
    var fields = {};
    for (var [i, field] of fieldRecords.entries()) {
      const getterReturnType = fieldTypes[i];
      const getter = field.getter;
      const getterContext = field.getterContext;
      const setterArgumentType = fieldTypes[i + fieldRecords.length];
      const setter = field.setter;
      const setterContext = field.setterContext;
      var write;
      if (!setterArgumentType.usesDestructor && !setterArgumentType.argStackAlloc) {
        // See the matching element-write logic in _embind_finalize_value_array.
        write = (ptr, o) => setter(setterContext, ptr, setterArgumentType.toWireType(null, o));
      } else {
        write = (ptr, o) => {
          var destructors = [];
          setter(setterContext, ptr, setterArgumentType.toWireType(destructors, o));
          runDestructors(destructors);
        };
      }
      fields[field.fieldName] = {
        read: ptr => getterReturnType.fromWireType(getter(getterContext, ptr)),
        write,
        optional: getterReturnType.optional
      };
    }
    return [ {
      name: reg.name,
      fromWireType: ptr => {
        var rv = {};
        for (var i in fields) {
          rv[i] = fields[i].read(ptr);
        }
        rawDestructor(ptr);
        return rv;
      },
      toWireType: (destructors, o) => {
        // todo: Here we have an opportunity for -O3 level "unsafe" optimizations:
        // assume all fields are present without checking.
        for (var fieldName in fields) {
          if (!(fieldName in o) && !fields[fieldName].optional) {
            throw new TypeError(`Missing field: "${fieldName}"`);
          }
        }
        var ptr;
        if (isTrivial && !destructors) {
          // See the matching branch in _embind_finalize_value_array: the
          // invoker manages a stack frame, so the temporary lives on the
          // wasm stack with no allocation and no destructor bookkeeping;
          // zero-filled to match the heap path's value-initialization.
          ptr = stackAlloc(valueSize);
          zeroMemory(ptr, valueSize);
        } else {
          ptr = rawConstructor();
          if (destructors) {
            destructors.push(rawDestructor, ptr);
          }
        }
        for (fieldName in fields) {
          fields[fieldName].write(ptr, o[fieldName]);
        }
        return ptr;
      },
      readValueFromPointer: readPointer,
      usesDestructor: !isTrivial,
      argStackAlloc: isTrivial
    } ];
  });
}

var AsciiToString_cache = {};

var AsciiToString = ptr => {
  ptr >>>= 0;
  var origPtr = ptr;
  var useCache = ptr >= 1024 && ptr < 25125;
  if (useCache) {
    var rtn = AsciiToString_cache[origPtr];
    if (rtn != null) {
      return rtn;
    }
  }
  var str = "";
  while (1) {
    var ch = HEAPU8[ptr++ >>> 0];
    if (!ch) break;
    str += String.fromCharCode(ch);
  }
  if (useCache) {
    AsciiToString_cache[origPtr] = str;
  }
  return str;
};

/** @type {!Int16Array} */ var HEAP16;

/** @type {!Int32Array} */ var HEAP32;

/** not-@type {!BigInt64Array} */ var HEAP64;

/** @type {!Uint16Array} */ var HEAPU16;

/** not-@type {!BigUint64Array} */ var HEAPU64;

var integerReadValueFromPointer = (name, width, signed) => {
  // integers are quite common, so generate very specialized functions
  switch (width) {
   case 1:
    return signed ? pointer => HEAP8[pointer >>> 0] : pointer => HEAPU8[pointer >>> 0];

   case 2:
    return signed ? pointer => HEAP16[((pointer) >>> 1) >>> 0] : pointer => HEAPU16[((pointer) >>> 1) >>> 0];

   case 4:
    return signed ? pointer => HEAP32[((pointer) >>> 2) >>> 0] : pointer => HEAPU32[((pointer) >>> 2) >>> 0];

   case 8:
    return signed ? pointer => HEAP64[((pointer) >>> 3) >>> 0] : pointer => HEAPU64[((pointer) >>> 3) >>> 0];

   default:
    throw new TypeError(`invalid integer width (${width}): ${name}`);
  }
};

/** @suppress {globalThis} */ function __embind_register_bigint(typeID, name, size, minRange, maxRange) {
  typeID >>>= 0;
  name >>>= 0;
  size >>>= 0;
  name = AsciiToString(name);
  const isUnsignedType = minRange === 0n;
  let fromWireType = value => value;
  if (isUnsignedType) {
    // uint64 get converted to int64 in ABI, fix them up like we do for 32-bit integers.
    const bitSize = size * 8;
    fromWireType = value => BigInt.asUintN(bitSize, value);
    maxRange = fromWireType(maxRange);
  }
  registerType(typeID, {
    name,
    fromWireType,
    toWireType: (destructors, value) => {
      if (typeof value === "number") {
        value = BigInt(value);
      }
      return value;
    },
    readValueFromPointer: integerReadValueFromPointer(name, size, !isUnsignedType)
  });
}

/** @suppress {globalThis} */ function __embind_register_bool(typeID, name, trueValue, falseValue) {
  typeID >>>= 0;
  name >>>= 0;
  name = AsciiToString(name);
  registerType(typeID, {
    name,
    fromWireType: function(wt) {
      // ambiguous emscripten ABI: sometimes return values are
      // true or false, and sometimes integers (0 or 1)
      return !!wt;
    },
    toWireType: function(destructors, o) {
      return o ? trueValue : falseValue;
    },
    readValueFromPointer: function(pointer) {
      return this.fromWireType(HEAPU8[pointer >>> 0]);
    }
  });
}

var finalizationRegistry = false;

var detachFinalizer = handle => {};

var runDestructor = $$ => {
  if ($$.smartPtr) {
    $$.smartPtrType.rawDestructor($$.smartPtr);
  } else {
    $$.ptrType.registeredClass.rawDestructor($$.ptr);
  }
};

var releaseClassHandle = $$ => {
  $$.count.value -= 1;
  var toDelete = 0 === $$.count.value;
  if (toDelete) {
    runDestructor($$);
  }
};

var attachFinalizer = handle => {
  if (!globalThis.FinalizationRegistry) {
    attachFinalizer = handle => handle;
    return handle;
  }
  // If the running environment has a FinalizationRegistry (see
  // https://github.com/tc39/proposal-weakrefs), then attach finalizers
  // for class handles.  We check for the presence of FinalizationRegistry
  // at run-time, not build-time.
  finalizationRegistry = new FinalizationRegistry(info => {
    releaseClassHandle(info.$$);
  });
  attachFinalizer = handle => {
    var $$ = handle.$$;
    var hasSmartPtr = !!$$.smartPtr;
    if (hasSmartPtr) {
      // We should not call the destructor on raw pointers in case other code expects the pointee to live
      var info = {
        $$
      };
      finalizationRegistry.register(handle, info, handle);
    }
    return handle;
  };
  detachFinalizer = handle => finalizationRegistry.unregister(handle);
  return attachFinalizer(handle);
};

var delayFunction;

var deletionQueue = [];

var flushPendingDeletes = () => {
  while (deletionQueue.length) {
    var obj = deletionQueue.pop();
    obj.$$.deleteScheduled = false;
    obj["delete"]();
  }
};

var shallowCopyInternalPointer = o => (({
  count: o.count,
  deleteScheduled: o.deleteScheduled,
  preservePointerOnDelete: o.preservePointerOnDelete,
  ptr: o.ptr,
  ptrType: o.ptrType,
  smartPtr: o.smartPtr,
  smartPtrType: o.smartPtrType
}));

var throwInstanceAlreadyDeleted = obj => {
  function getInstanceTypeName(handle) {
    return handle.$$.ptrType.registeredClass.name;
  }
  throwBindingError(getInstanceTypeName(obj) + " instance already deleted");
};

var init_ClassHandle = () => {
  let proto = ClassHandle.prototype;
  Object.assign(proto, {
    "isAliasOf"(other) {
      if (!(this instanceof ClassHandle)) {
        return false;
      }
      if (!(other instanceof ClassHandle)) {
        return false;
      }
      var leftClass = this.$$.ptrType.registeredClass;
      var left = this.$$.ptr;
      other.$$ = /** @type {Object} */ (other.$$);
      var rightClass = other.$$.ptrType.registeredClass;
      var right = other.$$.ptr;
      while (leftClass.baseClass) {
        left = leftClass.upcast(left);
        leftClass = leftClass.baseClass;
      }
      while (rightClass.baseClass) {
        right = rightClass.upcast(right);
        rightClass = rightClass.baseClass;
      }
      return leftClass === rightClass && left === right;
    },
    "clone"() {
      if (!this.$$.ptr) {
        throwInstanceAlreadyDeleted(this);
      }
      if (this.$$.preservePointerOnDelete) {
        this.$$.count.value += 1;
        return this;
      } else {
        var clone = attachFinalizer(Object.create(Object.getPrototypeOf(this), {
          $$: {
            value: shallowCopyInternalPointer(this.$$)
          }
        }));
        clone.$$.count.value += 1;
        clone.$$.deleteScheduled = false;
        return clone;
      }
    },
    "delete"() {
      if (!this.$$.ptr) {
        throwInstanceAlreadyDeleted(this);
      }
      if (this.$$.deleteScheduled && !this.$$.preservePointerOnDelete) {
        throwBindingError("Object already scheduled for deletion");
      }
      detachFinalizer(this);
      releaseClassHandle(this.$$);
      if (!this.$$.preservePointerOnDelete) {
        this.$$.smartPtr = undefined;
        this.$$.ptr = undefined;
      }
    },
    "isDeleted"() {
      return !this.$$.ptr;
    },
    "deleteLater"() {
      if (!this.$$.ptr) {
        throwInstanceAlreadyDeleted(this);
      }
      if (this.$$.deleteScheduled && !this.$$.preservePointerOnDelete) {
        throwBindingError("Object already scheduled for deletion");
      }
      deletionQueue.push(this);
      if (deletionQueue.length === 1 && delayFunction) {
        delayFunction(flushPendingDeletes);
      }
      this.$$.deleteScheduled = true;
      return this;
    }
  });
  // Support `using ...` from https://github.com/tc39/proposal-explicit-resource-management.
  const symbolDispose = Symbol.dispose;
  if (symbolDispose) {
    proto[symbolDispose] = proto["delete"];
  }
};

/** @constructor */ function ClassHandle() {}

/** @constructor */ function RegisteredClass(name, constructor, instancePrototype, rawDestructor, baseClass, getActualType, upcast, downcast) {
  this.name = name;
  this.constructor = constructor;
  this.instancePrototype = instancePrototype;
  this.rawDestructor = rawDestructor;
  this.baseClass = baseClass;
  this.getActualType = getActualType;
  this.upcast = upcast;
  this.downcast = downcast;
  this.pureVirtualFunctions = [];
}

var embindRepr = v => {
  if (v === null) {
    return "null";
  }
  var t = typeof v;
  if (t === "object" || t === "array" || t === "function") {
    return v.toString();
  } else {
    return "" + v;
  }
};

var upcastPointer = (ptr, ptrClass, desiredClass) => {
  while (ptrClass !== desiredClass) {
    if (!ptrClass.upcast) {
      throwBindingError(`Expected null or instance of ${desiredClass.name}, got an instance of ${ptrClass.name}`);
    }
    ptr = ptrClass.upcast(ptr);
    ptrClass = ptrClass.baseClass;
  }
  return ptr;
};

/** @suppress {globalThis} */ function constNoSmartPtrRawPointerToWireType(destructors, handle) {
  if (handle === null) {
    if (this.isReference) {
      throwBindingError(`null is not a valid ${this.name}`);
    }
    return 0;
  }
  if (!handle.$$) {
    throwBindingError(`Cannot pass "${embindRepr(handle)}" as a ${this.name}`);
  }
  if (!handle.$$.ptr) {
    throwBindingError(`Cannot pass deleted object as a pointer of type ${this.name}`);
  }
  var handleClass = handle.$$.ptrType.registeredClass;
  var ptr = upcastPointer(handle.$$.ptr, handleClass, this.registeredClass);
  return ptr;
}

var emval_freelist = [];

var emval_handles = [ 0, 1, , 1, null, 1, true, 1, false, 1 ];

var Emval = {
  toValue: handle => {
    if (!handle) {
      throwBindingError(`Cannot use deleted val. handle = ${handle}`);
    }
    return emval_handles[handle];
  },
  toHandle: value => {
    switch (value) {
     case undefined:
      return 2;

     case null:
      return 4;

     case true:
      return 6;

     case false:
      return 8;

     default:
      {
        const handle = emval_freelist.pop() || emval_handles.length;
        emval_handles[handle] = value;
        emval_handles[handle + 1] = 1;
        return handle;
      }
    }
  }
};

/** @suppress {globalThis} */ function genericPointerToWireType(destructors, handle) {
  var ptr;
  if (handle === null) {
    if (this.isReference) {
      throwBindingError(`null is not a valid ${this.name}`);
    }
    if (this.isSmartPointer) {
      ptr = this.rawConstructor();
      if (destructors !== null) {
        destructors.push(this.rawDestructor, ptr);
      }
      return ptr;
    } else {
      return 0;
    }
  }
  if (!handle || !handle.$$) {
    throwBindingError(`Cannot pass "${embindRepr(handle)}" as a ${this.name}`);
  }
  if (!handle.$$.ptr) {
    throwBindingError(`Cannot pass deleted object as a pointer of type ${this.name}`);
  }
  if (!this.isConst && handle.$$.ptrType.isConst) {
    throwBindingError(`Cannot convert argument of type ${(handle.$$.smartPtrType ? handle.$$.smartPtrType.name : handle.$$.ptrType.name)} to parameter type ${this.name}`);
  }
  var handleClass = handle.$$.ptrType.registeredClass;
  ptr = upcastPointer(handle.$$.ptr, handleClass, this.registeredClass);
  if (this.isSmartPointer) {
    // TODO: this is not strictly true
    // We could support BY_EMVAL conversions from raw pointers to smart pointers
    // because the smart pointer can hold a reference to the handle
    if (undefined === handle.$$.smartPtr) {
      throwBindingError("Passing raw pointer to smart pointer is illegal");
    }
    switch (this.sharingPolicy) {
     case 0:
      // no upcasting
      if (handle.$$.smartPtrType === this) {
        ptr = handle.$$.smartPtr;
      } else {
        throwBindingError(`Cannot convert argument of type ${(handle.$$.smartPtrType ? handle.$$.smartPtrType.name : handle.$$.ptrType.name)} to parameter type ${this.name}`);
      }
      break;

     case 1:
      ptr = handle.$$.smartPtr;
      break;

     case 2:
      if (handle.$$.smartPtrType === this) {
        ptr = handle.$$.smartPtr;
      } else {
        var clonedHandle = handle["clone"]();
        ptr = this.rawShare(ptr, Emval.toHandle(() => clonedHandle["delete"]()));
        if (destructors !== null) {
          destructors.push(this.rawDestructor, ptr);
        }
      }
      break;

     default:
      throwBindingError("Unsupported sharing policy");
    }
  }
  return ptr;
}

var downcastPointer = (ptr, ptrClass, desiredClass) => {
  if (ptrClass === desiredClass) {
    return ptr;
  }
  if (undefined === desiredClass.baseClass) {
    return null;
  }
  var rv = downcastPointer(ptr, ptrClass, desiredClass.baseClass);
  if (rv === null) {
    return null;
  }
  return desiredClass.downcast(rv);
};

var getBasestPointer = (class_, ptr) => {
  if (ptr === undefined) {
    throwBindingError("ptr should not be undefined");
  }
  while (class_.baseClass) {
    ptr = class_.upcast(ptr);
    class_ = class_.baseClass;
  }
  return ptr;
};

var registeredInstances = new Map;

var getInheritedInstance = (class_, ptr) => {
  ptr = getBasestPointer(class_, ptr);
  return registeredInstances.get(ptr);
};

var makeClassHandle = (prototype, record) => {
  if (!record.ptrType || !record.ptr) {
    throwInternalError("makeClassHandle requires ptr and ptrType");
  }
  var hasSmartPtrType = !!record.smartPtrType;
  var hasSmartPtr = !!record.smartPtr;
  if (hasSmartPtrType !== hasSmartPtr) {
    throwInternalError("Both smartPtrType and smartPtr must be specified");
  }
  record.count = {
    value: 1
  };
  return attachFinalizer(Object.create(prototype, {
    $$: {
      value: record,
      writable: true
    }
  }));
};

var registeredPointers = {};

/** @suppress {globalThis} */ function RegisteredPointer_fromWireType(ptr) {
  // ptr is a raw pointer (or a raw smartpointer)
  // rawPointer is a maybe-null raw pointer
  var rawPointer = this.getPointee(ptr);
  if (!rawPointer) {
    this.destructor(ptr);
    return null;
  }
  var registeredInstance = getInheritedInstance(this.registeredClass, rawPointer);
  if (undefined !== registeredInstance) {
    // JS object has been neutered, time to repopulate it
    if (0 === registeredInstance.$$.count.value) {
      registeredInstance.$$.ptr = rawPointer;
      registeredInstance.$$.smartPtr = ptr;
      return registeredInstance["clone"]();
    } else {
      // else, just increment reference count on existing object
      // it already has a reference to the smart pointer
      var rv = registeredInstance["clone"]();
      this.destructor(ptr);
      return rv;
    }
  }
  function makeDefaultHandle() {
    if (this.isSmartPointer) {
      return makeClassHandle(this.registeredClass.instancePrototype, {
        ptrType: this.pointeeType,
        ptr: rawPointer,
        smartPtrType: this,
        smartPtr: ptr
      });
    } else {
      return makeClassHandle(this.registeredClass.instancePrototype, {
        ptrType: this,
        ptr
      });
    }
  }
  var actualType = this.registeredClass.getActualType(rawPointer);
  var registeredPointerRecord = registeredPointers[actualType];
  if (!registeredPointerRecord) {
    return makeDefaultHandle.call(this);
  }
  var toType;
  if (this.isConst) {
    toType = registeredPointerRecord.constPointerType;
  } else {
    toType = registeredPointerRecord.pointerType;
  }
  var dp = downcastPointer(rawPointer, this.registeredClass, toType.registeredClass);
  if (dp === null) {
    return makeDefaultHandle.call(this);
  }
  if (this.isSmartPointer) {
    return makeClassHandle(toType.registeredClass.instancePrototype, {
      ptrType: toType,
      ptr: dp,
      smartPtrType: this,
      smartPtr: ptr
    });
  } else {
    return makeClassHandle(toType.registeredClass.instancePrototype, {
      ptrType: toType,
      ptr: dp
    });
  }
}

var init_RegisteredPointer = () => {
  Object.assign(RegisteredPointer.prototype, {
    getPointee(ptr) {
      if (this.rawGetPointee) {
        ptr = this.rawGetPointee(ptr);
      }
      return ptr;
    },
    destructor(ptr) {
      this.rawDestructor?.(ptr);
    },
    readValueFromPointer: readPointer,
    fromWireType: RegisteredPointer_fromWireType
  });
};

/** @suppress {globalThis} */ function nonConstNoSmartPtrRawPointerToWireType(destructors, handle) {
  if (handle === null) {
    if (this.isReference) {
      throwBindingError(`null is not a valid ${this.name}`);
    }
    return 0;
  }
  if (!handle.$$) {
    throwBindingError(`Cannot pass "${embindRepr(handle)}" as a ${this.name}`);
  }
  if (!handle.$$.ptr) {
    throwBindingError(`Cannot pass deleted object as a pointer of type ${this.name}`);
  }
  if (handle.$$.ptrType.isConst) {
    throwBindingError(`Cannot convert argument of type ${handle.$$.ptrType.name} to parameter type ${this.name}`);
  }
  var handleClass = handle.$$.ptrType.registeredClass;
  var ptr = upcastPointer(handle.$$.ptr, handleClass, this.registeredClass);
  return ptr;
}

/** @constructor
    @param {*=} pointeeType,
    @param {*=} sharingPolicy,
    @param {*=} rawGetPointee,
    @param {*=} rawConstructor,
    @param {*=} rawShare,
    @param {*=} rawDestructor,
     */ function RegisteredPointer(name, registeredClass, isReference, isConst, // smart pointer properties
isSmartPointer, pointeeType, sharingPolicy, rawGetPointee, rawConstructor, rawShare, rawDestructor) {
  this.name = name;
  this.registeredClass = registeredClass;
  this.isReference = isReference;
  this.isConst = isConst;
  // smart pointer properties
  this.isSmartPointer = isSmartPointer;
  this.pointeeType = pointeeType;
  this.sharingPolicy = sharingPolicy;
  this.rawGetPointee = rawGetPointee;
  this.rawConstructor = rawConstructor;
  this.rawShare = rawShare;
  this.rawDestructor = rawDestructor;
  if (!isSmartPointer && registeredClass.baseClass === undefined) {
    if (isConst) {
      this.toWireType = constNoSmartPtrRawPointerToWireType;
    } else {
      this.toWireType = nonConstNoSmartPtrRawPointerToWireType;
    }
  } else {
    this.toWireType = genericPointerToWireType;
    if (isSmartPointer) {
      this.usesDestructor = true;
    }
  }
}

var createNamedFunction = (name, func) => Object.defineProperty(func, "name", {
  value: name
});

var wasmTableMirror = [];

var getWasmTableEntry = funcPtr => {
  var func = wasmTableMirror[funcPtr];
  if (!func) {
    /** @suppress {checkTypes} */ wasmTableMirror[funcPtr] = func = wasmTable.get(funcPtr);
  }
  return func;
};

var dynCall = (sig, ptr, args = [], promising = false) => {
  var func = getWasmTableEntry(ptr);
  var rtn = func(...args);
  function convert(rtn) {
    return sig[0] == "p" ? rtn >>> 0 : rtn;
  }
  return convert(rtn);
};

var getDynCaller = (sig, ptr, promising = false) => (...args) => dynCall(sig, ptr, args, promising);

var embind__requireFunction = (signature, rawFunction, isAsync = false) => {
  signature = AsciiToString(signature);
  function makeDynCaller() {
    if (signature.includes("p")) {
      return getDynCaller(signature, rawFunction, isAsync);
    }
    var rtn = getWasmTableEntry(rawFunction);
    return rtn;
  }
  var fp = makeDynCaller();
  if (typeof fp !== "function") {
    throwBindingError(`unknown function pointer with signature ${signature}: ${rawFunction}`);
  }
  return fp;
};

var ensureOverloadTable = (proto, methodName, humanName) => {
  if (undefined === proto[methodName].overloadTable) {
    var prevFunc = proto[methodName];
    // Inject an overload resolver function that routes to the appropriate overload based on the number of arguments.
    proto[methodName] = function(...args) {
      // TODO This check can be removed in -O3 level "unsafe" optimizations.
      if (!proto[methodName].overloadTable[args.length]) {
        throwBindingError(`Function '${humanName}' called with an invalid number of arguments (${args.length}) - expects one of (${proto[methodName].overloadTable})!`);
      }
      return proto[methodName].overloadTable[args.length].apply(this, args);
    };
    // Move the previous function into the overload table.
    proto[methodName].overloadTable = [];
    proto[methodName].overloadTable[prevFunc.argCount] = prevFunc;
  }
};

/** @type {function(?, ?): boolean} */ var hasOwn = Object.hasOwn;

/** @param {number=} numArguments */ var exposePublicSymbol = (name, value, numArguments) => {
  if (hasOwn(Module, name)) {
    if (undefined === numArguments || (undefined !== Module[name].overloadTable && undefined !== Module[name].overloadTable[numArguments])) {
      throwBindingError(`Cannot register public name '${name}' twice`);
    }
    // We are exposing a function with the same name as an existing function. Create an overload table and a function selector
    // that routes between the two.
    ensureOverloadTable(Module, name, name);
    if (Module[name].overloadTable[numArguments]) {
      throwBindingError(`Cannot register multiple overloads of a function with the same number of arguments (${numArguments})!`);
    }
    // Add the new function into the overload table.
    Module[name].overloadTable[numArguments] = value;
  } else {
    Module[name] = value;
    Module[name].argCount = numArguments;
  }
};

const char_0 = 48;

const char_9 = 57;

var makeLegalFunctionName = name => {
  name = name.replace(/[^a-zA-Z0-9_]/g, "$");
  var f = name.charCodeAt(0);
  if (f >= char_0 && f <= char_9) {
    return `_${name}`;
  }
  return name;
};

/** @param {number=} numArguments */ var replacePublicSymbol = (name, value, numArguments) => {
  if (!hasOwn(Module, name)) {
    throwInternalError("Replacing nonexistent public symbol");
  }
  // If there's an overload table for this symbol, replace the symbol in the overload table instead.
  if (undefined !== Module[name].overloadTable && undefined !== numArguments) {
    Module[name].overloadTable[numArguments] = value;
  } else {
    Module[name] = value;
    Module[name].argCount = numArguments;
  }
};

class UnboundTypeError extends Error {}

var getTypeName = typeID => {
  var ptr = ___getTypeName(typeID);
  var rv = AsciiToString(ptr);
  _free(ptr);
  return rv;
};

var throwUnboundTypeError = (message, types) => {
  var unboundTypes = [];
  var seen = {};
  function visit(type) {
    if (seen[type]) {
      return;
    }
    if (registeredTypes[type]) {
      return;
    }
    if (typeDependencies[type]) {
      typeDependencies[type].forEach(visit);
      return;
    }
    unboundTypes.push(type);
    seen[type] = true;
  }
  types.forEach(visit);
  throw new UnboundTypeError(`${message}: ` + unboundTypes.map(getTypeName).join([ ", " ]));
};

function __embind_register_class(typeID, pointerTypeID, constPointerTypeID, baseClassTypeID, getActualTypeSignature, getActualType, upcastSignature, upcast, downcastSignature, downcast, name, destructorSignature, rawDestructor) {
  typeID >>>= 0;
  pointerTypeID >>>= 0;
  constPointerTypeID >>>= 0;
  baseClassTypeID >>>= 0;
  getActualTypeSignature >>>= 0;
  getActualType >>>= 0;
  upcastSignature >>>= 0;
  upcast >>>= 0;
  downcastSignature >>>= 0;
  downcast >>>= 0;
  name >>>= 0;
  destructorSignature >>>= 0;
  rawDestructor >>>= 0;
  name = AsciiToString(name);
  getActualType = embind__requireFunction(getActualTypeSignature, getActualType);
  upcast &&= embind__requireFunction(upcastSignature, upcast);
  downcast &&= embind__requireFunction(downcastSignature, downcast);
  rawDestructor = embind__requireFunction(destructorSignature, rawDestructor);
  var legalFunctionName = makeLegalFunctionName(name);
  exposePublicSymbol(legalFunctionName, function() {
    // this code cannot run if baseClassTypeID is zero
    throwUnboundTypeError(`Cannot construct ${name} due to unbound types`, [ baseClassTypeID ]);
  });
  whenDependentTypesAreResolved([ typeID, pointerTypeID, constPointerTypeID ], baseClassTypeID ? [ baseClassTypeID ] : [], base => {
    base = base[0];
    var baseClass;
    var basePrototype;
    if (baseClassTypeID) {
      baseClass = base.registeredClass;
      basePrototype = baseClass.instancePrototype;
    } else {
      basePrototype = ClassHandle.prototype;
    }
    var constructor = createNamedFunction(name, function(...args) {
      if (Object.getPrototypeOf(this) !== instancePrototype) {
        throw new BindingError(`Use 'new' to construct ${name}`);
      }
      if (undefined === registeredClass.constructor_body) {
        throw new BindingError(`${name} has no accessible constructor`);
      }
      var body = registeredClass.constructor_body[args.length];
      if (undefined === body) {
        throw new BindingError(`Tried to invoke ctor of ${name} with invalid number of parameters (${args.length}) - expected (${Object.keys(registeredClass.constructor_body).toString()}) parameters instead!`);
      }
      return body.apply(this, args);
    });
    var instancePrototype = Object.create(basePrototype, {
      constructor: {
        value: constructor
      }
    });
    constructor.prototype = instancePrototype;
    var registeredClass = new RegisteredClass(name, constructor, instancePrototype, rawDestructor, baseClass, getActualType, upcast, downcast);
    if (registeredClass.baseClass) {
      // Keep track of class hierarchy. Used to allow sub-classes to inherit class functions.
      registeredClass.baseClass.__derivedClasses ??= [];
      registeredClass.baseClass.__derivedClasses.push(registeredClass);
    }
    var referenceConverter = new RegisteredPointer(name, registeredClass, true, false, false);
    var pointerConverter = new RegisteredPointer(name + "*", registeredClass, false, false, false);
    var constPointerConverter = new RegisteredPointer(name + " const*", registeredClass, false, true, false);
    registeredPointers[typeID] = {
      pointerType: pointerConverter,
      constPointerType: constPointerConverter
    };
    replacePublicSymbol(legalFunctionName, constructor);
    return [ referenceConverter, pointerConverter, constPointerConverter ];
  });
}

function argsUseStackAlloc(argTypes) {
  // Skip return value at index 0 - only arguments stack-allocate.
  for (var i = 1; i < argTypes.length; ++i) {
    if (argTypes[i] !== null && argTypes[i].argStackAlloc) {
      return true;
    }
  }
  return false;
}

var stackRestore = val => __emscripten_stack_restore(val);

var stackSave = () => _emscripten_stack_get_current();

var invokerFunctions = {
  "fffd1": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire, toArg0Wire) {
    return function(arg0) {
      var destructors = [];
      var arg0Wired = toArg0Wire(destructors, arg0);
      invoker(fn, arg0Wired);
      runDestructors(destructors);
    };
  },
  "fffd2": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire, toArg0Wire, toArg1Wire) {
    return function(arg0, arg1) {
      var destructors = [];
      var arg0Wired = toArg0Wire(destructors, arg0);
      var arg1Wired = toArg1Wire(destructors, arg1);
      invoker(fn, arg0Wired, arg1Wired);
      runDestructors(destructors);
    };
  },
  "fffn0": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire) {
    return function() {
      invoker(fn);
    };
  },
  "fffn1": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire, toArg0Wire) {
    return function(arg0) {
      var arg0Wired = toArg0Wire(null, arg0);
      invoker(fn, arg0Wired);
    };
  },
  "fffn2": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire, toArg0Wire, toArg1Wire) {
    return function(arg0, arg1) {
      var arg0Wired = toArg0Wire(null, arg0);
      var arg1Wired = toArg1Wire(null, arg1);
      invoker(fn, arg0Wired, arg1Wired);
    };
  },
  "fffs1": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire, stackSave, stackRestore, toArg0Wire) {
    return function(arg0) {
      var sp = stackSave();
      var arg0Wired = toArg0Wire(null, arg0);
      invoker(fn, arg0Wired);
      stackRestore(sp);
    };
  },
  "fffs2": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire, stackSave, stackRestore, toArg0Wire, toArg1Wire) {
    return function(arg0, arg1) {
      var sp = stackSave();
      var arg0Wired = toArg0Wire(null, arg0);
      var arg1Wired = toArg1Wire(null, arg1);
      invoker(fn, arg0Wired, arg1Wired);
      stackRestore(sp);
    };
  },
  "ftfd1": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire, toArg0Wire) {
    return function(arg0) {
      var destructors = [];
      var arg0Wired = toArg0Wire(destructors, arg0);
      var rv = invoker(fn, arg0Wired);
      runDestructors(destructors);
      var ret = fromRetWire(rv);
      return ret;
    };
  },
  "ftfd2": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire, toArg0Wire, toArg1Wire) {
    return function(arg0, arg1) {
      var destructors = [];
      var arg0Wired = toArg0Wire(destructors, arg0);
      var arg1Wired = toArg1Wire(destructors, arg1);
      var rv = invoker(fn, arg0Wired, arg1Wired);
      runDestructors(destructors);
      var ret = fromRetWire(rv);
      return ret;
    };
  },
  "ftfd3": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire, toArg0Wire, toArg1Wire, toArg2Wire) {
    return function(arg0, arg1, arg2) {
      var destructors = [];
      var arg0Wired = toArg0Wire(destructors, arg0);
      var arg1Wired = toArg1Wire(destructors, arg1);
      var arg2Wired = toArg2Wire(destructors, arg2);
      var rv = invoker(fn, arg0Wired, arg1Wired, arg2Wired);
      runDestructors(destructors);
      var ret = fromRetWire(rv);
      return ret;
    };
  },
  "ftfd5": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire, toArg0Wire, toArg1Wire, toArg2Wire, toArg3Wire, toArg4Wire) {
    return function(arg0, arg1, arg2, arg3, arg4) {
      var destructors = [];
      var arg0Wired = toArg0Wire(destructors, arg0);
      var arg1Wired = toArg1Wire(destructors, arg1);
      var arg2Wired = toArg2Wire(destructors, arg2);
      var arg3Wired = toArg3Wire(destructors, arg3);
      var arg4Wired = toArg4Wire(destructors, arg4);
      var rv = invoker(fn, arg0Wired, arg1Wired, arg2Wired, arg3Wired, arg4Wired);
      runDestructors(destructors);
      var ret = fromRetWire(rv);
      return ret;
    };
  },
  "ftfn0": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire) {
    return function() {
      var rv = invoker(fn);
      var ret = fromRetWire(rv);
      return ret;
    };
  },
  "ftfn1": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire, toArg0Wire) {
    return function(arg0) {
      var arg0Wired = toArg0Wire(null, arg0);
      var rv = invoker(fn, arg0Wired);
      var ret = fromRetWire(rv);
      return ret;
    };
  },
  "ftfn2": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire, toArg0Wire, toArg1Wire) {
    return function(arg0, arg1) {
      var arg0Wired = toArg0Wire(null, arg0);
      var arg1Wired = toArg1Wire(null, arg1);
      var rv = invoker(fn, arg0Wired, arg1Wired);
      var ret = fromRetWire(rv);
      return ret;
    };
  },
  "ftfn3": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire, toArg0Wire, toArg1Wire, toArg2Wire) {
    return function(arg0, arg1, arg2) {
      var arg0Wired = toArg0Wire(null, arg0);
      var arg1Wired = toArg1Wire(null, arg1);
      var arg2Wired = toArg2Wire(null, arg2);
      var rv = invoker(fn, arg0Wired, arg1Wired, arg2Wired);
      var ret = fromRetWire(rv);
      return ret;
    };
  },
  "ftfn5": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire, toArg0Wire, toArg1Wire, toArg2Wire, toArg3Wire, toArg4Wire) {
    return function(arg0, arg1, arg2, arg3, arg4) {
      var arg0Wired = toArg0Wire(null, arg0);
      var arg1Wired = toArg1Wire(null, arg1);
      var arg2Wired = toArg2Wire(null, arg2);
      var arg3Wired = toArg3Wire(null, arg3);
      var arg4Wired = toArg4Wire(null, arg4);
      var rv = invoker(fn, arg0Wired, arg1Wired, arg2Wired, arg3Wired, arg4Wired);
      var ret = fromRetWire(rv);
      return ret;
    };
  },
  "ftfs1": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire, stackSave, stackRestore, toArg0Wire) {
    return function(arg0) {
      var sp = stackSave();
      var arg0Wired = toArg0Wire(null, arg0);
      var rv = invoker(fn, arg0Wired);
      stackRestore(sp);
      var ret = fromRetWire(rv);
      return ret;
    };
  },
  "ftfs2": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire, stackSave, stackRestore, toArg0Wire, toArg1Wire) {
    return function(arg0, arg1) {
      var sp = stackSave();
      var arg0Wired = toArg0Wire(null, arg0);
      var arg1Wired = toArg1Wire(null, arg1);
      var rv = invoker(fn, arg0Wired, arg1Wired);
      stackRestore(sp);
      var ret = fromRetWire(rv);
      return ret;
    };
  },
  "ftfs3": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire, stackSave, stackRestore, toArg0Wire, toArg1Wire, toArg2Wire) {
    return function(arg0, arg1, arg2) {
      var sp = stackSave();
      var arg0Wired = toArg0Wire(null, arg0);
      var arg1Wired = toArg1Wire(null, arg1);
      var arg2Wired = toArg2Wire(null, arg2);
      var rv = invoker(fn, arg0Wired, arg1Wired, arg2Wired);
      stackRestore(sp);
      var ret = fromRetWire(rv);
      return ret;
    };
  },
  "ftfs5": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire, stackSave, stackRestore, toArg0Wire, toArg1Wire, toArg2Wire, toArg3Wire, toArg4Wire) {
    return function(arg0, arg1, arg2, arg3, arg4) {
      var sp = stackSave();
      var arg0Wired = toArg0Wire(null, arg0);
      var arg1Wired = toArg1Wire(null, arg1);
      var arg2Wired = toArg2Wire(null, arg2);
      var arg3Wired = toArg3Wire(null, arg3);
      var arg4Wired = toArg4Wire(null, arg4);
      var rv = invoker(fn, arg0Wired, arg1Wired, arg2Wired, arg3Wired, arg4Wired);
      stackRestore(sp);
      var ret = fromRetWire(rv);
      return ret;
    };
  },
  "tffd1": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire, toArg0Wire) {
    return function(arg0) {
      var destructors = [];
      var thisWired = toClassParamWire(destructors, this);
      var arg0Wired = toArg0Wire(destructors, arg0);
      invoker(fn, thisWired, arg0Wired);
      runDestructors(destructors);
    };
  },
  "tffd2": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire, toArg0Wire, toArg1Wire) {
    return function(arg0, arg1) {
      var destructors = [];
      var thisWired = toClassParamWire(destructors, this);
      var arg0Wired = toArg0Wire(destructors, arg0);
      var arg1Wired = toArg1Wire(destructors, arg1);
      invoker(fn, thisWired, arg0Wired, arg1Wired);
      runDestructors(destructors);
    };
  },
  "tffn0": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire) {
    return function() {
      var thisWired = toClassParamWire(null, this);
      invoker(fn, thisWired);
    };
  },
  "tffn1": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire, toArg0Wire) {
    return function(arg0) {
      var thisWired = toClassParamWire(null, this);
      var arg0Wired = toArg0Wire(null, arg0);
      invoker(fn, thisWired, arg0Wired);
    };
  },
  "tffn2": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire, toArg0Wire, toArg1Wire) {
    return function(arg0, arg1) {
      var thisWired = toClassParamWire(null, this);
      var arg0Wired = toArg0Wire(null, arg0);
      var arg1Wired = toArg1Wire(null, arg1);
      invoker(fn, thisWired, arg0Wired, arg1Wired);
    };
  },
  "tffs1": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire, stackSave, stackRestore, toArg0Wire) {
    return function(arg0) {
      var sp = stackSave();
      var thisWired = toClassParamWire(null, this);
      var arg0Wired = toArg0Wire(null, arg0);
      invoker(fn, thisWired, arg0Wired);
      stackRestore(sp);
    };
  },
  "tffs2": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire, stackSave, stackRestore, toArg0Wire, toArg1Wire) {
    return function(arg0, arg1) {
      var sp = stackSave();
      var thisWired = toClassParamWire(null, this);
      var arg0Wired = toArg0Wire(null, arg0);
      var arg1Wired = toArg1Wire(null, arg1);
      invoker(fn, thisWired, arg0Wired, arg1Wired);
      stackRestore(sp);
    };
  },
  "ttfd1": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire, toArg0Wire) {
    return function(arg0) {
      var destructors = [];
      var thisWired = toClassParamWire(destructors, this);
      var arg0Wired = toArg0Wire(destructors, arg0);
      var rv = invoker(fn, thisWired, arg0Wired);
      runDestructors(destructors);
      var ret = fromRetWire(rv);
      return ret;
    };
  },
  "ttfd2": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire, toArg0Wire, toArg1Wire) {
    return function(arg0, arg1) {
      var destructors = [];
      var thisWired = toClassParamWire(destructors, this);
      var arg0Wired = toArg0Wire(destructors, arg0);
      var arg1Wired = toArg1Wire(destructors, arg1);
      var rv = invoker(fn, thisWired, arg0Wired, arg1Wired);
      runDestructors(destructors);
      var ret = fromRetWire(rv);
      return ret;
    };
  },
  "ttfd3": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire, toArg0Wire, toArg1Wire, toArg2Wire) {
    return function(arg0, arg1, arg2) {
      var destructors = [];
      var thisWired = toClassParamWire(destructors, this);
      var arg0Wired = toArg0Wire(destructors, arg0);
      var arg1Wired = toArg1Wire(destructors, arg1);
      var arg2Wired = toArg2Wire(destructors, arg2);
      var rv = invoker(fn, thisWired, arg0Wired, arg1Wired, arg2Wired);
      runDestructors(destructors);
      var ret = fromRetWire(rv);
      return ret;
    };
  },
  "ttfd4": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire, toArg0Wire, toArg1Wire, toArg2Wire, toArg3Wire) {
    return function(arg0, arg1, arg2, arg3) {
      var destructors = [];
      var thisWired = toClassParamWire(destructors, this);
      var arg0Wired = toArg0Wire(destructors, arg0);
      var arg1Wired = toArg1Wire(destructors, arg1);
      var arg2Wired = toArg2Wire(destructors, arg2);
      var arg3Wired = toArg3Wire(destructors, arg3);
      var rv = invoker(fn, thisWired, arg0Wired, arg1Wired, arg2Wired, arg3Wired);
      runDestructors(destructors);
      var ret = fromRetWire(rv);
      return ret;
    };
  },
  "ttfd5": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire, toArg0Wire, toArg1Wire, toArg2Wire, toArg3Wire, toArg4Wire) {
    return function(arg0, arg1, arg2, arg3, arg4) {
      var destructors = [];
      var thisWired = toClassParamWire(destructors, this);
      var arg0Wired = toArg0Wire(destructors, arg0);
      var arg1Wired = toArg1Wire(destructors, arg1);
      var arg2Wired = toArg2Wire(destructors, arg2);
      var arg3Wired = toArg3Wire(destructors, arg3);
      var arg4Wired = toArg4Wire(destructors, arg4);
      var rv = invoker(fn, thisWired, arg0Wired, arg1Wired, arg2Wired, arg3Wired, arg4Wired);
      runDestructors(destructors);
      var ret = fromRetWire(rv);
      return ret;
    };
  },
  "ttfn0": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire) {
    return function() {
      var thisWired = toClassParamWire(null, this);
      var rv = invoker(fn, thisWired);
      var ret = fromRetWire(rv);
      return ret;
    };
  },
  "ttfn1": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire, toArg0Wire) {
    return function(arg0) {
      var thisWired = toClassParamWire(null, this);
      var arg0Wired = toArg0Wire(null, arg0);
      var rv = invoker(fn, thisWired, arg0Wired);
      var ret = fromRetWire(rv);
      return ret;
    };
  },
  "ttfn2": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire, toArg0Wire, toArg1Wire) {
    return function(arg0, arg1) {
      var thisWired = toClassParamWire(null, this);
      var arg0Wired = toArg0Wire(null, arg0);
      var arg1Wired = toArg1Wire(null, arg1);
      var rv = invoker(fn, thisWired, arg0Wired, arg1Wired);
      var ret = fromRetWire(rv);
      return ret;
    };
  },
  "ttfn3": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire, toArg0Wire, toArg1Wire, toArg2Wire) {
    return function(arg0, arg1, arg2) {
      var thisWired = toClassParamWire(null, this);
      var arg0Wired = toArg0Wire(null, arg0);
      var arg1Wired = toArg1Wire(null, arg1);
      var arg2Wired = toArg2Wire(null, arg2);
      var rv = invoker(fn, thisWired, arg0Wired, arg1Wired, arg2Wired);
      var ret = fromRetWire(rv);
      return ret;
    };
  },
  "ttfn4": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire, toArg0Wire, toArg1Wire, toArg2Wire, toArg3Wire) {
    return function(arg0, arg1, arg2, arg3) {
      var thisWired = toClassParamWire(null, this);
      var arg0Wired = toArg0Wire(null, arg0);
      var arg1Wired = toArg1Wire(null, arg1);
      var arg2Wired = toArg2Wire(null, arg2);
      var arg3Wired = toArg3Wire(null, arg3);
      var rv = invoker(fn, thisWired, arg0Wired, arg1Wired, arg2Wired, arg3Wired);
      var ret = fromRetWire(rv);
      return ret;
    };
  },
  "ttfn5": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire, toArg0Wire, toArg1Wire, toArg2Wire, toArg3Wire, toArg4Wire) {
    return function(arg0, arg1, arg2, arg3, arg4) {
      var thisWired = toClassParamWire(null, this);
      var arg0Wired = toArg0Wire(null, arg0);
      var arg1Wired = toArg1Wire(null, arg1);
      var arg2Wired = toArg2Wire(null, arg2);
      var arg3Wired = toArg3Wire(null, arg3);
      var arg4Wired = toArg4Wire(null, arg4);
      var rv = invoker(fn, thisWired, arg0Wired, arg1Wired, arg2Wired, arg3Wired, arg4Wired);
      var ret = fromRetWire(rv);
      return ret;
    };
  },
  "ttfs1": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire, stackSave, stackRestore, toArg0Wire) {
    return function(arg0) {
      var sp = stackSave();
      var thisWired = toClassParamWire(null, this);
      var arg0Wired = toArg0Wire(null, arg0);
      var rv = invoker(fn, thisWired, arg0Wired);
      stackRestore(sp);
      var ret = fromRetWire(rv);
      return ret;
    };
  },
  "ttfs2": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire, stackSave, stackRestore, toArg0Wire, toArg1Wire) {
    return function(arg0, arg1) {
      var sp = stackSave();
      var thisWired = toClassParamWire(null, this);
      var arg0Wired = toArg0Wire(null, arg0);
      var arg1Wired = toArg1Wire(null, arg1);
      var rv = invoker(fn, thisWired, arg0Wired, arg1Wired);
      stackRestore(sp);
      var ret = fromRetWire(rv);
      return ret;
    };
  },
  "ttfs3": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire, stackSave, stackRestore, toArg0Wire, toArg1Wire, toArg2Wire) {
    return function(arg0, arg1, arg2) {
      var sp = stackSave();
      var thisWired = toClassParamWire(null, this);
      var arg0Wired = toArg0Wire(null, arg0);
      var arg1Wired = toArg1Wire(null, arg1);
      var arg2Wired = toArg2Wire(null, arg2);
      var rv = invoker(fn, thisWired, arg0Wired, arg1Wired, arg2Wired);
      stackRestore(sp);
      var ret = fromRetWire(rv);
      return ret;
    };
  },
  "ttfs4": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire, stackSave, stackRestore, toArg0Wire, toArg1Wire, toArg2Wire, toArg3Wire) {
    return function(arg0, arg1, arg2, arg3) {
      var sp = stackSave();
      var thisWired = toClassParamWire(null, this);
      var arg0Wired = toArg0Wire(null, arg0);
      var arg1Wired = toArg1Wire(null, arg1);
      var arg2Wired = toArg2Wire(null, arg2);
      var arg3Wired = toArg3Wire(null, arg3);
      var rv = invoker(fn, thisWired, arg0Wired, arg1Wired, arg2Wired, arg3Wired);
      stackRestore(sp);
      var ret = fromRetWire(rv);
      return ret;
    };
  },
  "ttfs5": function anonymous(humanName, throwBindingError, invoker, fn, runDestructors, fromRetWire, toClassParamWire, stackSave, stackRestore, toArg0Wire, toArg1Wire, toArg2Wire, toArg3Wire, toArg4Wire) {
    return function(arg0, arg1, arg2, arg3, arg4) {
      var sp = stackSave();
      var thisWired = toClassParamWire(null, this);
      var arg0Wired = toArg0Wire(null, arg0);
      var arg1Wired = toArg1Wire(null, arg1);
      var arg2Wired = toArg2Wire(null, arg2);
      var arg3Wired = toArg3Wire(null, arg3);
      var arg4Wired = toArg4Wire(null, arg4);
      var rv = invoker(fn, thisWired, arg0Wired, arg1Wired, arg2Wired, arg3Wired, arg4Wired);
      stackRestore(sp);
      var ret = fromRetWire(rv);
      return ret;
    };
  }
};

function usesDestructorStack(argTypes) {
  // Skip return value at index 0 - it's not deleted here.
  for (var i = 1; i < argTypes.length; ++i) {
    if (argTypes[i]?.usesDestructor) {
      return true;
    }
  }
  return false;
}

function craftInvokerFunction(humanName, argTypes, classType, cppInvokerFunc, cppTargetFunc, /** boolean= */ isAsync) {
  // humanName: a human-readable string name for the function to be generated.
  // argTypes: An array that contains the embind type objects for all types in the function signature.
  //    argTypes[0] is the type object for the function return value.
  //    argTypes[1] is the type object for function this object/class type, or null if not crafting an invoker for a class method.
  //    argTypes[2...] are the actual function parameters.
  // classType: The embind type object for the class to be bound, or null if this is not a method of a class.
  // cppInvokerFunc: JS Function object to the C++-side function that interops into C++ code.
  // cppTargetFunc: Function pointer (an integer to FUNCTION_TABLE) to the target C++ function the cppInvokerFunc will end up calling.
  // isAsync: Optional. If true, returns an async function. Async bindings are only supported with JSPI.
  var argCount = argTypes.length;
  if (argCount < 2) {
    throwBindingError("argTypes array size mismatch! Must at least get return value and receiver (this) types!");
  }
  var isClassMethodFunc = (argTypes[1] !== null && classType !== null);
  // Free functions with signature "void function()" do not need an invoker that marshalls between wire types.
  // TODO: This omits argument count check - enable only at -O3 or similar.
  //    if (ENABLE_UNSAFE_OPTS && argCount == 2 && argTypes[0].name == 'void' && !isClassMethodFunc) {
  //       return FUNCTION_TABLE[fn];
  //    }
  // Determine if we need to use a dynamic stack to store the destructors for the function parameters.
  var needsDestructorStack = usesDestructorStack(argTypes);
  // Stack-allocating trivial value types get a stackSave/stackRestore
  // bracket around the call; see createJsInvoker for the async carve-outs.
  var argsNeedStack = argsUseStackAlloc(argTypes);
  var useStackFrame = argsNeedStack && !isAsync && !needsDestructorStack;
  if (argsNeedStack && !useStackFrame) {
    needsDestructorStack = true;
  }
  var returns = !argTypes[0].isVoid;
  var expectedArgCount = argCount - 2;
  // Build the arguments that will be passed into the closure around the invoker
  // function.
  var retType = argTypes[0];
  var instType = argTypes[1];
  var closureArgs = [ humanName, throwBindingError, cppInvokerFunc, cppTargetFunc, runDestructors, retType.fromWireType.bind(retType), instType?.toWireType.bind(instType) ];
  if (useStackFrame) {
    // Must mirror the `args1.push('stackSave', 'stackRestore')` in createJsInvoker.
    closureArgs.push(stackSave, stackRestore);
  }
  for (var i = 2; i < argCount; ++i) {
    var argType = argTypes[i];
    closureArgs.push(argType.toWireType.bind(argType));
  }
  var cleanupMode = useStackFrame ? "s" : (needsDestructorStack ? "d" : "n");
  var signature = `${isClassMethodFunc ? "t" : "f"}${returns ? "t" : "f"}${isAsync ? "t" : "f"}${cleanupMode}${expectedArgCount}`;
  var invokerFactory = invokerFunctions[signature];
  var invokerFn = invokerFactory(...closureArgs);
  return createNamedFunction(humanName, invokerFn);
}

var heap32VectorToArray = (count, firstElement) => {
  var array = [];
  for (var i = 0; i < count; i++) {
    // TODO(https://github.com/emscripten-core/emscripten/issues/17310):
    // Find a way to hoist the `>> 2` or `>> 3` out of this loop.
    array.push(HEAPU32[(((firstElement) + (i * 4)) >>> 2) >>> 0]);
  }
  return array;
};

function __embind_register_class_constructor(classTypeID, argCount, rawArgTypesAddr, invokerSignature, invoker, rawConstructor) {
  classTypeID >>>= 0;
  rawArgTypesAddr >>>= 0;
  invokerSignature >>>= 0;
  invoker >>>= 0;
  rawConstructor >>>= 0;
  var argTypeIDs = heap32VectorToArray(argCount, rawArgTypesAddr);
  invoker = embind__requireFunction(invokerSignature, invoker);
  whenDependentTypesAreResolved([], [ classTypeID ], classType => {
    classType = classType[0];
    var humanName = `constructor ${classType.name}`;
    if (undefined === classType.registeredClass.constructor_body) {
      classType.registeredClass.constructor_body = [];
    }
    if (undefined !== classType.registeredClass.constructor_body[argCount - 1]) {
      throw new BindingError(`Cannot register multiple constructors with identical number of parameters (${argCount - 1}) for class '${classType.name}'! Overload resolution is currently only performed using the parameter count, not actual type info!`);
    }
    classType.registeredClass.constructor_body[argCount - 1] = () => {
      throwUnboundTypeError(`Cannot construct ${classType.name} due to unbound types`, argTypeIDs);
    };
    whenDependentTypesAreResolved([], argTypeIDs, argTypes => {
      // Insert empty slot for context type (argTypes[1]).
      argTypes.splice(1, 0, null);
      classType.registeredClass.constructor_body[argCount - 1] = craftInvokerFunction(humanName, argTypes, null, invoker, rawConstructor);
      return [];
    });
    return [];
  });
}

var getFunctionName = signature => {
  signature = signature.trim();
  const argsIndex = signature.indexOf("(");
  if (argsIndex === -1) return signature;
  return signature.slice(0, argsIndex);
};

function __embind_register_class_function(classTypeID, methodName, argCount, rawArgTypesAddr, // [ReturnType, ThisType, Args...]
invokerSignature, rawInvoker, context, isPureVirtual, isAsync, isNonnullReturn) {
  classTypeID >>>= 0;
  methodName >>>= 0;
  rawArgTypesAddr >>>= 0;
  invokerSignature >>>= 0;
  rawInvoker >>>= 0;
  context >>>= 0;
  var argTypeIDs = heap32VectorToArray(argCount, rawArgTypesAddr);
  methodName = AsciiToString(methodName);
  methodName = getFunctionName(methodName);
  rawInvoker = embind__requireFunction(invokerSignature, rawInvoker, isAsync);
  whenDependentTypesAreResolved([], [ classTypeID ], classType => {
    classType = classType[0];
    var humanName = `${classType.name}.${methodName}`;
    if (methodName.startsWith("@@")) {
      methodName = Symbol[methodName.substring(2)];
    }
    if (isPureVirtual) {
      classType.registeredClass.pureVirtualFunctions.push(methodName);
    }
    function unboundTypesHandler() {
      throwUnboundTypeError(`Cannot call ${humanName} due to unbound types`, argTypeIDs);
    }
    var proto = classType.registeredClass.instancePrototype;
    var method = proto[methodName];
    if (undefined === method || (undefined === method.overloadTable && method.className !== classType.name && method.argCount === argCount - 2)) {
      // This is the first overload to be registered, OR we are replacing a
      // function in the base class with a function in the derived class.
      unboundTypesHandler.argCount = argCount - 2;
      unboundTypesHandler.className = classType.name;
      proto[methodName] = unboundTypesHandler;
    } else {
      // There was an existing function with the same name registered. Set up
      // a function overload routing table.
      ensureOverloadTable(proto, methodName, humanName);
      proto[methodName].overloadTable[argCount - 2] = unboundTypesHandler;
    }
    whenDependentTypesAreResolved([], argTypeIDs, argTypes => {
      var memberFunction = craftInvokerFunction(humanName, argTypes, classType, rawInvoker, context, isAsync);
      // Replace the initial unbound-handler-stub function with the
      // appropriate member function, now that all types are resolved. If
      // multiple overloads are registered for this function, the function
      // goes into an overload table.
      if (undefined === proto[methodName].overloadTable) {
        // Set argCount in case an overload is registered later
        memberFunction.argCount = argCount - 2;
        proto[methodName] = memberFunction;
      } else {
        proto[methodName].overloadTable[argCount - 2] = memberFunction;
      }
      return [];
    });
    return [];
  });
}

const EMVAL_LAST_RESERVED_HANDLE = 9;

var emval_exception_decrefs = [];

function __emval_decref(handle) {
  handle >>>= 0;
  if (handle > EMVAL_LAST_RESERVED_HANDLE && 0 === --emval_handles[handle + 1]) {
    var value = emval_handles[handle];
    emval_handles[handle] = undefined;
    // In case the value is a C++ exception, decrement the refcount, so the
    // memory can be freed correctly
    var destructor = emval_exception_decrefs[handle];
    if (destructor) {
      emval_exception_decrefs[handle] = undefined;
      destructor(value);
    }
    emval_freelist.push(handle);
  }
}

var EmValType = {
  name: "emscripten::val",
  fromWireType: handle => {
    var rv = Emval.toValue(handle);
    __emval_decref(handle);
    return rv;
  },
  toWireType: (destructors, value) => Emval.toHandle(value),
  readValueFromPointer: readPointer
};

function __embind_register_emval(typeID) {
  typeID >>>= 0;
  return registerType(typeID, EmValType);
}

var enumReadValueFromPointer = (name, width, signed) => {
  switch (width) {
   case 1:
    return signed ? function(pointer) {
      return this.fromWireType(HEAP8[pointer >>> 0]);
    } : function(pointer) {
      return this.fromWireType(HEAPU8[pointer >>> 0]);
    };

   case 2:
    return signed ? function(pointer) {
      return this.fromWireType(HEAP16[((pointer) >>> 1) >>> 0]);
    } : function(pointer) {
      return this.fromWireType(HEAPU16[((pointer) >>> 1) >>> 0]);
    };

   case 4:
    return signed ? function(pointer) {
      return this.fromWireType(HEAP32[((pointer) >>> 2) >>> 0]);
    } : function(pointer) {
      return this.fromWireType(HEAPU32[((pointer) >>> 2) >>> 0]);
    };

   default:
    throw new TypeError(`invalid integer width (${width}): ${name}`);
  }
};

function getEnumValueType(rawValueType) {
  // This must match the values of enum_value_type in wire.h
  return !rawValueType ? "object" : (rawValueType === 1 ? "number" : "string");
}

/** @suppress {globalThis} */ function __embind_register_enum(typeID, name, size, isSigned, rawValueType) {
  typeID >>>= 0;
  name >>>= 0;
  size >>>= 0;
  name = AsciiToString(name);
  const valueType = getEnumValueType(rawValueType);
  switch (valueType) {
   case "object":
    {
      function ctor() {}
      ctor.values = {};
      registerType(typeID, {
        name,
        constructor: ctor,
        valueType,
        fromWireType: function(c) {
          return this.constructor.values[c];
        },
        toWireType: (destructors, c) => c.value,
        readValueFromPointer: enumReadValueFromPointer(name, size, isSigned)
      });
      exposePublicSymbol(name, ctor);
      break;
    }

   case "number":
    {
      var keysMap = {};
      registerType(typeID, {
        name,
        keysMap,
        valueType,
        fromWireType: c => c,
        toWireType: (destructors, c) => c,
        readValueFromPointer: enumReadValueFromPointer(name, size, isSigned)
      });
      exposePublicSymbol(name, keysMap);
      // Just exposes a simple dict. argCount is meaningless here,
      delete Module[name].argCount;
      break;
    }

   case "string":
    {
      var valuesMap = {};
      var reverseMap = {};
      var keysMap = {};
      registerType(typeID, {
        name,
        valuesMap,
        reverseMap,
        keysMap,
        valueType,
        fromWireType: function(c) {
          return this.reverseMap[c];
        },
        toWireType: function(destructors, c) {
          return this.valuesMap[c];
        },
        readValueFromPointer: enumReadValueFromPointer(name, size, isSigned)
      });
      exposePublicSymbol(name, keysMap);
      // Just exposes a simple dict. argCount is meaningless here,
      delete Module[name].argCount;
      break;
    }
  }
}

var requireRegisteredType = (typeID, humanName) => {
  var impl = registeredTypes[typeID];
  if (undefined === impl) {
    throwBindingError(`${humanName} has unknown type ${getTypeName(typeID)}`);
  }
  return impl;
};

function __embind_register_enum_value(enumTypeID, name, enumValue) {
  enumTypeID >>>= 0;
  name >>>= 0;
  var enumType = requireRegisteredType(enumTypeID, "enum");
  name = AsciiToString(name);
  switch (enumType.valueType) {
   case "object":
    {
      var Enum = enumType.constructor;
      var Value = Object.create(enumType.constructor.prototype, {
        value: {
          value: enumValue
        },
        constructor: {
          value: createNamedFunction(`${enumType.name}_${name}`, function() {})
        }
      });
      Enum.values[enumValue] = Value;
      Enum[name] = Value;
      break;
    }

   case "number":
    {
      enumType.keysMap[name] = enumValue;
      break;
    }

   case "string":
    {
      enumType.valuesMap[name] = enumValue;
      enumType.reverseMap[enumValue] = name;
      enumType.keysMap[name] = name;
      break;
    }
  }
}

/** @type {!Float32Array} */ var HEAPF32;

/** @type {!Float64Array} */ var HEAPF64;

var floatReadValueFromPointer = (name, width) => {
  switch (width) {
   case 4:
    return function(pointer) {
      return this.fromWireType(HEAPF32[((pointer) >>> 2) >>> 0]);
    };

   case 8:
    return function(pointer) {
      return this.fromWireType(HEAPF64[((pointer) >>> 3) >>> 0]);
    };

   default:
    throw new TypeError(`invalid float width (${width}): ${name}`);
  }
};

function __embind_register_float(typeID, name, size) {
  typeID >>>= 0;
  name >>>= 0;
  size >>>= 0;
  name = AsciiToString(name);
  registerType(typeID, {
    name,
    fromWireType: value => value,
    toWireType: (destructors, value) => value,
    readValueFromPointer: floatReadValueFromPointer(name, size)
  });
}

function __embind_register_function(name, argCount, rawArgTypesAddr, signature, rawInvoker, fn, isAsync, isNonnullReturn) {
  name >>>= 0;
  rawArgTypesAddr >>>= 0;
  signature >>>= 0;
  rawInvoker >>>= 0;
  fn >>>= 0;
  var argTypeIDs = heap32VectorToArray(argCount, rawArgTypesAddr);
  name = AsciiToString(name);
  name = getFunctionName(name);
  rawInvoker = embind__requireFunction(signature, rawInvoker, isAsync);
  exposePublicSymbol(name, function() {
    throwUnboundTypeError(`Cannot call ${name} due to unbound types`, argTypeIDs);
  }, argCount - 1);
  whenDependentTypesAreResolved([], argTypeIDs, argTypes => {
    var invokerArgsArray = [ argTypes[0], null ].concat(argTypes.slice(1));
    replacePublicSymbol(name, craftInvokerFunction(name, invokerArgsArray, null, rawInvoker, fn, isAsync), argCount - 1);
    return [];
  });
}

/** @suppress {globalThis} */ function __embind_register_integer(typeID, name, size, minRange, maxRange) {
  typeID >>>= 0;
  name >>>= 0;
  size >>>= 0;
  name = AsciiToString(name);
  const isUnsignedType = minRange === 0;
  let fromWireType = value => value;
  if (isUnsignedType) {
    var bitshift = 32 - 8 * size;
    fromWireType = value => (value << bitshift) >>> bitshift;
    maxRange = fromWireType(maxRange);
  }
  registerType(typeID, {
    name,
    fromWireType,
    toWireType: (destructors, value) => value,
    readValueFromPointer: integerReadValueFromPointer(name, size, minRange !== 0)
  });
}

/**
   * @param {number} ptr
   * @param {string} type
   */ function getValue(ptr, type = "i8") {
  if (type.endsWith("*")) type = "*";
  switch (type) {
   case "i1":
    return HEAP8[ptr >>> 0];

   case "i8":
    return HEAP8[ptr >>> 0];

   case "i16":
    return HEAP16[((ptr) >>> 1) >>> 0];

   case "i32":
    return HEAP32[((ptr) >>> 2) >>> 0];

   case "i64":
    return HEAP64[((ptr) >>> 3) >>> 0];

   case "float":
    return HEAPF32[((ptr) >>> 2) >>> 0];

   case "double":
    return HEAPF64[((ptr) >>> 3) >>> 0];

   case "*":
    return HEAPU32[((ptr) >>> 2) >>> 0];

   default:
    abort(`invalid type for getValue: ${type}`);
  }
}

var installIndexedIterator = (proto, sizeMethodName, getMethodName) => {
  const makeIterator = (size, getValue) => {
    let index = 0;
    return {
      next() {
        if (index >= size) {
          return {
            done: true
          };
        }
        const current = index;
        index++;
        const value = getValue(current);
        return {
          value,
          done: false
        };
      },
      [Symbol.iterator]() {
        return this;
      }
    };
  };
  if (!proto[Symbol.iterator]) {
    proto[Symbol.iterator] = function() {
      const size = this[sizeMethodName]();
      return makeIterator(size, i => this[getMethodName](i));
    };
  }
};

function __embind_register_iterable(classTypeID, elementTypeID, sizeMethodName, getMethodName) {
  classTypeID >>>= 0;
  elementTypeID >>>= 0;
  sizeMethodName >>>= 0;
  getMethodName >>>= 0;
  sizeMethodName = AsciiToString(sizeMethodName);
  getMethodName = AsciiToString(getMethodName);
  whenDependentTypesAreResolved([], [ classTypeID, elementTypeID ], types => {
    const classType = types[0];
    installIndexedIterator(classType.registeredClass.instancePrototype, sizeMethodName, getMethodName);
    return [];
  });
}

function __embind_register_memory_view(typeID, dataTypeIndex, name) {
  typeID >>>= 0;
  name >>>= 0;
  var typeMapping = [ Int8Array, Uint8Array, Int16Array, Uint16Array, Int32Array, Uint32Array, Float32Array, Float64Array, Uint8ClampedArray, BigInt64Array, BigUint64Array ];
  var TA = typeMapping[dataTypeIndex];
  function decodeMemoryView(handle) {
    var size = HEAPU32[((handle) >>> 2) >>> 0];
    var data = HEAPU32[(((handle) + (4)) >>> 2) >>> 0];
    return new TA(HEAP8.buffer, data, size);
  }
  name = AsciiToString(name);
  registerType(typeID, {
    name,
    fromWireType: decodeMemoryView,
    readValueFromPointer: decodeMemoryView
  }, {
    ignoreDuplicateRegistrations: true
  });
}

var EmValOptionalType = Object.assign({
  optional: true
}, EmValType);

function __embind_register_optional(optionalTypeID, typeID) {
  optionalTypeID >>>= 0;
  typeID >>>= 0;
  registerType(optionalTypeID, EmValOptionalType);
}

var UTF8Decoder = globalThis.TextDecoder && new TextDecoder;

/**
   * heapOrArray is either a regular array, or a JavaScript typed array view.
   * @param {number} idx
   * @param {number=} maxBytesToRead
   * @param {boolean=} ignoreNul
   * @return {number}
   */ var findStringEnd = (heapOrArray, idx, maxBytesToRead, ignoreNul) => {
  var maxIdx = idx + maxBytesToRead;
  if (ignoreNul) return maxIdx;
  // TextDecoder needs to know the byte length in advance, it doesn't stop on
  // null terminator by itself.
  // As a tiny code save trick, compare idx against maxIdx using a negation,
  // so that maxBytesToRead=undefined/NaN means Infinity.
  while (heapOrArray[idx] && !(idx >= maxIdx)) ++idx;
  return idx;
};

/**
   * Given a pointer 'idx' to a null-terminated UTF8-encoded string in the given
   * array that contains uint8 values, returns a copy of that string as a
   * Javascript String object.
   * heapOrArray is either a regular array, or a JavaScript typed array view.
   * @param {number=} idx
   * @param {number=} maxBytesToRead
   * @param {boolean=} ignoreNul - If true, the function will not stop on a NUL character.
   * @return {string}
   */ var UTF8ArrayToString = (heapOrArray, idx = 0, maxBytesToRead, ignoreNul) => {
  idx >>>= 0;
  var endPtr = findStringEnd(heapOrArray, idx, maxBytesToRead, ignoreNul);
  // When using conditional TextDecoder, skip it for short strings as the overhead of the native call is not worth it.
  if (endPtr - idx > 16 && heapOrArray.buffer && UTF8Decoder) {
    return UTF8Decoder.decode(heapOrArray.subarray(idx, endPtr));
  }
  var str = "";
  while (idx < endPtr) {
    // For UTF8 byte structure, see:
    // http://en.wikipedia.org/wiki/UTF-8#Description
    // https://www.ietf.org/rfc/rfc2279.txt
    // https://tools.ietf.org/html/rfc3629
    var u0 = heapOrArray[idx++];
    if (!(u0 & 128)) {
      str += String.fromCharCode(u0);
      continue;
    }
    var u1 = heapOrArray[idx++] & 63;
    if ((u0 & 224) == 192) {
      str += String.fromCharCode(((u0 & 31) << 6) | u1);
      continue;
    }
    var u2 = heapOrArray[idx++] & 63;
    if ((u0 & 240) == 224) {
      u0 = ((u0 & 15) << 12) | (u1 << 6) | u2;
    } else {
      u0 = ((u0 & 7) << 18) | (u1 << 12) | (u2 << 6) | (heapOrArray[idx++] & 63);
    }
    if (u0 < 65536) {
      str += String.fromCharCode(u0);
    } else {
      var ch = u0 - 65536;
      str += String.fromCharCode(55296 | (ch >> 10), 56320 | (ch & 1023));
    }
  }
  return str;
};

var UTF8ToString_cache = {};

/**
   * Given a pointer 'ptr' to a null-terminated UTF8-encoded string in the
   * emscripten HEAP, returns a copy of that string as a Javascript String object.
   *
   * @param {number} ptr
   * @param {number=} maxBytesToRead - An optional length that specifies the
   *   maximum number of bytes to read. You can omit this parameter to scan the
   *   string until the first 0 byte. If maxBytesToRead is passed, and the string
   *   at [ptr, ptr+maxBytesToReadr[ contains a null byte in the middle, then the
   *   string will cut short at that byte index.
   * @param {boolean=} ignoreNul - If true, the function will not stop on a NUL character.
   * @return {string}
   */ var UTF8ToString = (ptr, maxBytesToRead, ignoreNul) => {
  ptr >>>= 0;
  // Only cache full string reads (when maxBytesToRead is omitted).
  // We use `== null` here since its shorter than `=== undefined`
  var useCache = maxBytesToRead == null && ptr >= 1024 && ptr < 25125;
  if (useCache) {
    var rtn = UTF8ToString_cache[ptr];
    if (rtn != null) {
      return rtn;
    }
  }
  var rtn = ptr ? UTF8ArrayToString(HEAPU8, ptr, maxBytesToRead, ignoreNul) : "";
  if (useCache) {
    UTF8ToString_cache[ptr] = rtn;
  }
  return rtn;
};

var lengthBytesUTF8 = str => {
  var len = 0;
  for (var i = 0; i < str.length; ++i) {
    var u = str.codePointAt(i);
    if (u <= 127) {
      len++;
    } else if (u <= 2047) {
      len += 2;
    } else if (u <= 65535) {
      len += 3;
    } else {
      len += 4;
      // Gotcha: if codePoint is over 0xFFFF, it is represented as a surrogate pair in UTF-16.
      // We need to manually skip over the second code unit for correct iteration.
      i++;
    }
  }
  return len;
};

var stringToUTF8Array = (str, heap, outIdx, maxBytesToWrite) => {
  outIdx >>>= 0;
  // Parameter maxBytesToWrite is not optional. Negative values, 0, null,
  // undefined and false each don't write out any bytes.
  if (!(maxBytesToWrite > 0)) return 0;
  var startIdx = outIdx;
  var endIdx = outIdx + maxBytesToWrite - 1;
  // -1 for string null terminator.
  for (var i = 0; i < str.length; ++i) {
    // For UTF8 byte structure, see http://en.wikipedia.org/wiki/UTF-8#Description
    // and https://www.ietf.org/rfc/rfc2279.txt
    // and https://tools.ietf.org/html/rfc3629
    var u = str.codePointAt(i);
    if (u <= 127) {
      if (outIdx >= endIdx) break;
      heap[outIdx++ >>> 0] = u;
    } else if (u <= 2047) {
      if (outIdx + 1 >= endIdx) break;
      heap[outIdx++ >>> 0] = 192 | (u >> 6);
      heap[outIdx++ >>> 0] = 128 | (u & 63);
    } else if (u <= 65535) {
      if (outIdx + 2 >= endIdx) break;
      heap[outIdx++ >>> 0] = 224 | (u >> 12);
      heap[outIdx++ >>> 0] = 128 | ((u >> 6) & 63);
      heap[outIdx++ >>> 0] = 128 | (u & 63);
    } else {
      if (outIdx + 3 >= endIdx) break;
      heap[outIdx++ >>> 0] = 240 | (u >> 18);
      heap[outIdx++ >>> 0] = 128 | ((u >> 12) & 63);
      heap[outIdx++ >>> 0] = 128 | ((u >> 6) & 63);
      heap[outIdx++ >>> 0] = 128 | (u & 63);
      // Gotcha: if codePoint is over 0xFFFF, it is represented as a surrogate pair in UTF-16.
      // We need to manually skip over the second code unit for correct iteration.
      i++;
    }
  }
  // Null-terminate the pointer to the buffer.
  heap[outIdx >>> 0] = 0;
  return outIdx - startIdx;
};

var stringToUTF8 = (str, outPtr, maxBytesToWrite) => stringToUTF8Array(str, HEAPU8, outPtr, maxBytesToWrite);

function __embind_register_std_string(typeID, name) {
  typeID >>>= 0;
  name >>>= 0;
  name = AsciiToString(name);
  const stdStringIsUTF8 = true;
  registerType(typeID, {
    name,
    // For some method names we use string keys here since they are part of
    // the public/external API and/or used by the runtime-generated code.
    fromWireType(value) {
      var length = HEAPU32[((value) >>> 2) >>> 0];
      var payload = value + 4;
      var str;
      if (stdStringIsUTF8) {
        str = UTF8ToString(payload, length, true);
      } else {
        str = "";
        for (var i = 0; i < length; ++i) {
          str += String.fromCharCode(HEAPU8[payload + i >>> 0]);
        }
      }
      _free(value);
      return str;
    },
    toWireType(destructors, value) {
      if (value instanceof ArrayBuffer) {
        value = new Uint8Array(value);
      }
      var length;
      var valueIsOfTypeString = (typeof value === "string");
      // We accept `string` or array views with single byte elements
      if (!(valueIsOfTypeString || (ArrayBuffer.isView(value) && value.BYTES_PER_ELEMENT == 1))) {
        throwBindingError("Cannot pass non-string to std::string");
      }
      if (stdStringIsUTF8 && valueIsOfTypeString) {
        length = lengthBytesUTF8(value);
      } else {
        length = value.length;
      }
      // assumes POINTER_SIZE alignment
      var base = _malloc(4 + length + 1);
      var ptr = base + 4;
      HEAPU32[((base) >>> 2) >>> 0] = length;
      if (valueIsOfTypeString) {
        if (stdStringIsUTF8) {
          stringToUTF8(value, ptr, length + 1);
        } else {
          for (var i = 0; i < length; ++i) {
            var charCode = value.charCodeAt(i);
            if (charCode > 255) {
              _free(base);
              throwBindingError("String has UTF-16 code units that do not fit in 8 bits");
            }
            HEAPU8[ptr + i >>> 0] = charCode;
          }
        }
      } else {
        HEAPU8.set(value, ptr >>> 0);
      }
      return base;
    },
    readValueFromPointer: readPointer
  });
}

var UTF16Decoder = globalThis.TextDecoder ? new TextDecoder("utf-16le") : undefined;

var UTF16ToString = (ptr, maxBytesToRead, ignoreNul) => {
  var idx = ((ptr) >>> 1);
  var endIdx = findStringEnd(HEAPU16, idx, maxBytesToRead / 2, ignoreNul);
  // When using conditional TextDecoder, skip it for short strings as the overhead of the native call is not worth it.
  if (endIdx - idx > 16 && UTF16Decoder) return UTF16Decoder.decode(HEAPU16.subarray(idx >>> 0, endIdx >>> 0));
  // Fallback: decode without UTF16Decoder
  var str = "";
  // If maxBytesToRead is not passed explicitly, it will be undefined, and the
  // for-loop's condition will always evaluate to true. The loop is then
  // terminated on the first null char.
  for (var i = idx; i < endIdx; ++i) {
    var codeUnit = HEAPU16[i >>> 0];
    // fromCharCode constructs a character from a UTF-16 code unit, so we can
    // pass the UTF16 string right through.
    str += String.fromCharCode(codeUnit);
  }
  return str;
};

var UTF32ToString = (ptr, maxBytesToRead, ignoreNul) => {
  var str = "";
  var startIdx = ((ptr) >>> 2);
  // If maxBytesToRead is not passed explicitly, it will be undefined, and this
  // will always evaluate to true. This saves on code size.
  for (var i = 0; !(i >= maxBytesToRead / 4); i++) {
    var utf32 = HEAPU32[startIdx + i >>> 0];
    if (!utf32 && !ignoreNul) break;
    str += String.fromCodePoint(utf32);
  }
  return str;
};

var lengthBytesUTF16 = str => str.length * 2;

var lengthBytesUTF32 = str => {
  var len = 0;
  for (var i = 0; i < str.length; ++i) {
    var codePoint = str.codePointAt(i);
    // Gotcha: if codePoint is over 0xFFFF, it is represented as a surrogate pair in UTF-16.
    // We need to manually skip over the second code unit for correct iteration.
    if (codePoint > 65535) {
      i++;
    }
    len += 4;
  }
  return len;
};

var stringToUTF16 = (str, outPtr, maxBytesToWrite = 2147483647) => {
  if (maxBytesToWrite < 2) return 0;
  maxBytesToWrite -= 2;
  // Null terminator.
  var startPtr = outPtr;
  var numCharsToWrite = (maxBytesToWrite < str.length * 2) ? (maxBytesToWrite / 2) : str.length;
  for (var i = 0; i < numCharsToWrite; ++i) {
    // charCodeAt returns a UTF-16 encoded code unit, so it can be directly written to the HEAP.
    var codeUnit = str.charCodeAt(i);
    // possibly a lead surrogate
    HEAP16[((outPtr) >>> 1) >>> 0] = codeUnit;
    outPtr += 2;
  }
  // Null-terminate the pointer to the HEAP.
  HEAP16[((outPtr) >>> 1) >>> 0] = 0;
  return outPtr - startPtr;
};

var stringToUTF32 = (str, outPtr, maxBytesToWrite = 2147483647) => {
  outPtr >>>= 0;
  if (maxBytesToWrite < 4) return 0;
  var startPtr = outPtr;
  var endPtr = startPtr + maxBytesToWrite - 4;
  for (var i = 0; i < str.length; ++i) {
    var codePoint = str.codePointAt(i);
    // Gotcha: if codePoint is over 0xFFFF, it is represented as a surrogate pair in UTF-16.
    // We need to manually skip over the second code unit for correct iteration.
    if (codePoint > 65535) {
      i++;
    }
    HEAP32[((outPtr) >>> 2) >>> 0] = codePoint;
    outPtr += 4;
    if (outPtr + 4 > endPtr) break;
  }
  // Null-terminate the pointer to the HEAP.
  HEAP32[((outPtr) >>> 2) >>> 0] = 0;
  return outPtr - startPtr;
};

function __embind_register_std_wstring(typeID, charSize, name) {
  typeID >>>= 0;
  charSize >>>= 0;
  name >>>= 0;
  name = AsciiToString(name);
  var decodeString, encodeString, lengthBytesUTF;
  if (charSize === 2) {
    decodeString = UTF16ToString;
    encodeString = stringToUTF16;
    lengthBytesUTF = lengthBytesUTF16;
  } else {
    decodeString = UTF32ToString;
    encodeString = stringToUTF32;
    lengthBytesUTF = lengthBytesUTF32;
  }
  registerType(typeID, {
    name,
    fromWireType: value => {
      // Code mostly taken from _embind_register_std_string fromWireType
      var length = HEAPU32[((value) >>> 2) >>> 0];
      var str = decodeString(value + 4, length * charSize, true);
      _free(value);
      return str;
    },
    toWireType: (destructors, value) => {
      if (!(typeof value === "string")) {
        throwBindingError(`Cannot pass non-string to C++ string type ${name}`);
      }
      // assumes POINTER_SIZE alignment
      var length = lengthBytesUTF(value);
      var ptr = _malloc(4 + length + charSize);
      HEAPU32[((ptr) >>> 2) >>> 0] = length / charSize;
      encodeString(value, ptr + 4, length + charSize);
      return ptr;
    },
    readValueFromPointer: readPointer
  });
}

function __embind_register_value_object(typeID, name, constructorSignature, rawConstructor, destructorSignature, rawDestructor, valueSize, isTrivial) {
  typeID >>>= 0;
  name >>>= 0;
  constructorSignature >>>= 0;
  rawConstructor >>>= 0;
  destructorSignature >>>= 0;
  rawDestructor >>>= 0;
  valueSize >>>= 0;
  structRegistrations[typeID] = {
    name: AsciiToString(name),
    rawConstructor: embind__requireFunction(constructorSignature, rawConstructor),
    rawDestructor: embind__requireFunction(destructorSignature, rawDestructor),
    valueSize,
    isTrivial: !!isTrivial,
    fields: []
  };
}

function __embind_register_value_object_field(structTypeID, fieldName, getterReturnTypeID, getterSignature, getter, getterContext, setterArgumentTypeID, setterSignature, setter, setterContext) {
  structTypeID >>>= 0;
  fieldName >>>= 0;
  getterReturnTypeID >>>= 0;
  getterSignature >>>= 0;
  getter >>>= 0;
  getterContext >>>= 0;
  setterArgumentTypeID >>>= 0;
  setterSignature >>>= 0;
  setter >>>= 0;
  setterContext >>>= 0;
  structRegistrations[structTypeID].fields.push({
    fieldName: AsciiToString(fieldName),
    getterReturnTypeID,
    getter: embind__requireFunction(getterSignature, getter),
    getterContext,
    setterArgumentTypeID,
    setter: embind__requireFunction(setterSignature, setter),
    setterContext
  });
}

function __embind_register_void(typeID, name) {
  typeID >>>= 0;
  name >>>= 0;
  name = AsciiToString(name);
  registerType(typeID, {
    isVoid: true,
    // void return values can be optimized out sometimes
    name,
    fromWireType: () => undefined,
    // TODO: assert if anything else is given?
    toWireType: (destructors, o) => undefined
  });
}

function __emval_array_to_memory_view(dst, src) {
  dst >>>= 0;
  src >>>= 0;
  dst = Emval.toValue(dst);
  src = Emval.toValue(src);
  dst.set(src);
}

var emval_methodCallers = [];

var emval_addMethodCaller = caller => {
  var id = emval_methodCallers.length;
  emval_methodCallers.push(caller);
  return id;
};

var emval_returnValue = (toReturnWire, destructorsRef, handle) => {
  var destructors = [];
  var result = toReturnWire(destructors, handle);
  if (destructors.length) {
    // void, primitives and any other types w/o destructors don't need to allocate a handle
    HEAPU32[((destructorsRef) >>> 2) >>> 0] = Emval.toHandle(destructors);
  }
  return result;
};

var emval_symbols = {};

var getStringOrSymbol = address => {
  var symbol = emval_symbols[address];
  if (symbol === undefined) {
    return AsciiToString(address);
  }
  return symbol;
};

var emval_invokerFunctions = {
  "1t0": toReturnWire => (handle, methodName, destructorsRef, args) => emval_returnValue(toReturnWire, destructorsRef, Emval.toValue(handle)[getStringOrSymbol(methodName)]()),
  "3t1": (toReturnWire, argFromPtr0) => (handle, methodName, destructorsRef, args) => emval_returnValue(toReturnWire, destructorsRef, argFromPtr0(args))
};

var emval_lookupTypes = (argCount, argTypes) => {
  var a = new Array(argCount);
  for (var i = 0; i < argCount; ++i) {
    a[i] = requireRegisteredType(HEAPU32[(((argTypes) + (i * 4)) >>> 2) >>> 0], `parameter ${i}`);
  }
  return a;
};

function __emval_create_invoker(argCount, argTypesPtr, kind) {
  argTypesPtr >>>= 0;
  var [retType, ...argTypes] = emval_lookupTypes(argCount, argTypesPtr);
  var argFromPtr = argTypes.map(type => type.readValueFromPointer.bind(type));
  argCount--;
  // remove the extracted return type
  var signature = `${kind}${retType.isVoid ? "f" : "t"}${argCount}`;
  var invokerFactory = emval_invokerFunctions[signature];
  var closureArgs = retType.isVoid ? argFromPtr : [ retType.toWireType.bind(retType), ...argFromPtr ];
  var invokerFunction = invokerFactory(...closureArgs);
  var functionName = `methodCaller<(${argTypes.map(t => t.name)}) => ${retType.name}>`;
  return emval_addMethodCaller(createNamedFunction(functionName, invokerFunction));
}

function __emval_equals(first, second) {
  first >>>= 0;
  second >>>= 0;
  first = Emval.toValue(first);
  second = Emval.toValue(second);
  return first == second;
}

function __emval_get_property(handle, key) {
  handle >>>= 0;
  key >>>= 0;
  handle = Emval.toValue(handle);
  key = Emval.toValue(key);
  return Emval.toHandle(handle[key]);
}

function __emval_incref(handle) {
  handle >>>= 0;
  if (handle > EMVAL_LAST_RESERVED_HANDLE) {
    emval_handles[handle + 1] += 1;
  }
}

function __emval_invoke(caller, handle, methodName, destructorsRef, args) {
  caller >>>= 0;
  handle >>>= 0;
  methodName >>>= 0;
  destructorsRef >>>= 0;
  args >>>= 0;
  return emval_methodCallers[caller](handle, methodName, destructorsRef, args);
}

function __emval_new_cstring(v) {
  v >>>= 0;
  return Emval.toHandle(getStringOrSymbol(v));
}

function __emval_new_object() {
  return Emval.toHandle({});
}

function __emval_run_destructors(handle) {
  handle >>>= 0;
  var destructors = Emval.toValue(handle);
  runDestructors(destructors);
  __emval_decref(handle);
}

function __emval_set_property(handle, key, value) {
  handle >>>= 0;
  key >>>= 0;
  value >>>= 0;
  handle = Emval.toValue(handle);
  key = Emval.toValue(key);
  value = Emval.toValue(value);
  handle[key] = value;
}

const EINVAL = 28;

const ENOSYS = 52;

const __WASI_CLOCKID_REALTIME = 0;

const INT53_MAX = 9007199254740992;

const INT53_MIN = -9007199254740992;

var bigintToI53Checked = num => (num < INT53_MIN || num > INT53_MAX) ? NaN : Number(num);

const __WASI_CLOCKID_THREAD_CPUTIME_ID = 3;

var checkWasiClock = clock_id => clock_id >= __WASI_CLOCKID_REALTIME && clock_id <= __WASI_CLOCKID_THREAD_CPUTIME_ID;

const nowIsMonotonic = 1;

var _emscripten_date_now = () => Date.now();

var _emscripten_get_now = () => performance.now();

function _clock_time_get(clk_id, ignored_precision, ptime) {
  ignored_precision = bigintToI53Checked(ignored_precision);
  ptime >>>= 0;
  if (!checkWasiClock(clk_id)) {
    return EINVAL;
  }
  var now;
  // all wasi clocks but realtime are monotonic
  if (clk_id === __WASI_CLOCKID_REALTIME) {
    now = _emscripten_date_now();
  } else if (nowIsMonotonic) {
    now = _emscripten_get_now();
  } else {
    return ENOSYS;
  }
  // "now" is in ms, and wasi times are in ns.
  var nsec = Math.round(now * 1e6);
  HEAP64[((ptime) >>> 3) >>> 0] = BigInt(nsec);
  return 0;
}

var alignMemory = (size, alignment) => Math.ceil(size / alignment) * alignment;

var getHeapMax = () => // Stay one Wasm page short of 4GB: while e.g. Chrome is able to allocate
// full 4GB Wasm memories, the size will wrap back to 0 bytes in Wasm side
// for any code that deals with heap sizes, which would require special
// casing all heap size related code to treat 0 specially.
4294901760;

var growMemory = size => {
  var oldHeapSize = wasmMemory.buffer.byteLength;
  var pages = ((size - oldHeapSize + 65535) / 65536) | 0;
  try {
    // round size grow request up to wasm page size (fixed 64KB per spec)
    wasmMemory.grow(pages);
    // .grow() takes a delta compared to the previous size
    updateMemoryViews();
    return 1;
  } catch (e) {}
};

function _emscripten_resize_heap(requestedSize) {
  requestedSize >>>= 0;
  var oldSize = HEAPU8.length;
  // With multithreaded builds, races can happen (another thread might increase the size
  // in between), so return a failure, and let the caller retry.
  // Memory resize rules:
  // 1.  Always increase heap size to at least the requested size, rounded up
  //     to next page multiple.
  // 2a. If MEMORY_GROWTH_LINEAR_STEP == -1, excessively resize the heap
  //     geometrically: increase the heap size according to
  //     MEMORY_GROWTH_GEOMETRIC_STEP factor (default +20%), At most
  //     overreserve by MEMORY_GROWTH_GEOMETRIC_CAP bytes (default 96MB).
  // 2b. If MEMORY_GROWTH_LINEAR_STEP != -1, excessively resize the heap
  //     linearly: increase the heap size by at least
  //     MEMORY_GROWTH_LINEAR_STEP bytes.
  // 3.  Max size for the heap is capped at 2048MB-WASM_PAGE_SIZE, or by
  //     MAXIMUM_MEMORY, or by ASAN limit, depending on which is smallest
  // 4.  If we were unable to allocate as much memory, it may be due to
  //     over-eager decision to excessively reserve due to (3) above.
  //     Hence if an allocation fails, cut down on the amount of excess
  //     growth, in an attempt to succeed to perform a smaller allocation.
  // A limit is set for how much we can grow. We should not exceed that
  // (the wasm binary specifies it, so if we tried, we'd fail anyhow).
  var maxHeapSize = getHeapMax();
  if (requestedSize > maxHeapSize) {
    return false;
  }
  // Loop through potential heap size increases. If we attempt a too eager
  // reservation that fails, cut down on the attempted size and reserve a
  // smaller bump instead. (max 3 times, chosen somewhat arbitrarily)
  for (var cutDown = 1; cutDown <= 4; cutDown *= 2) {
    var overGrownHeapSize = oldSize * (1 + .2 / cutDown);
    // ensure geometric growth
    // but limit overreserving (default to capping at +96MB overgrowth at most)
    overGrownHeapSize = Math.min(overGrownHeapSize, requestedSize + 100663296);
    var newSize = Math.min(maxHeapSize, alignMemory(Math.max(requestedSize, overGrownHeapSize), 65536));
    var replacement = growMemory(newSize);
    if (replacement) {
      return true;
    }
  }
  return false;
}

/**
   * @param {number} ptr
   * @param {number} value
   * @param {string} type
   */ function setValue(ptr, value, type = "i8") {
  if (type.endsWith("*")) type = "*";
  switch (type) {
   case "i1":
    HEAP8[ptr >>> 0] = value;
    break;

   case "i8":
    HEAP8[ptr >>> 0] = value;
    break;

   case "i16":
    HEAP16[((ptr) >>> 1) >>> 0] = value;
    break;

   case "i32":
    HEAP32[((ptr) >>> 2) >>> 0] = value;
    break;

   case "i64":
    HEAP64[((ptr) >>> 3) >>> 0] = BigInt(value);
    break;

   case "float":
    HEAPF32[((ptr) >>> 2) >>> 0] = value;
    break;

   case "double":
    HEAPF64[((ptr) >>> 3) >>> 0] = value;
    break;

   case "*":
    HEAPU32[((ptr) >>> 2) >>> 0] = value;
    break;

   default:
    abort(`invalid type for setValue: ${type}`);
  }
}

var uleb128EncodeWithLen = arr => {
  const n = arr.length;
  // Note: this LEB128 length encoding produces extra byte for n < 128,
  // but we don't care as it's only used in a temporary representation.
  return [ (n % 128) | 128, n >> 7, ...arr ];
};

var wasmTypeCodes = {
  "i": 127,
  // i32
  "p": 127,
  // i32
  "j": 126,
  // i64
  "f": 125,
  // f32
  "d": 124,
  // f64
  "e": 111
};

var generateTypePack = types => uleb128EncodeWithLen(Array.from(types, type => {
  var code = wasmTypeCodes[type];
  return code;
}));

var wrapperModuleCache = {};

var convertJsFunctionToWasm = (func, sig) => {
  var module = wrapperModuleCache[sig];
  if (!module) {
    // TODO: If the type reflection proposal ever makes progress we can use
    // it here instead of creatign a new module.
    var bytes = Uint8Array.of(0, 97, 115, 109, // magic ("\0asm")
    1, 0, 0, 0, // version: 1
    1, // Type section code
    // The module is static, with the exception of the type section, which is
    // generated based on the signature passed in.
    ...uleb128EncodeWithLen([ 1, // count: 1
    96, // param types
    ...generateTypePack(sig.slice(1)), // return types (for now only supporting [] if `void` and single [T] otherwise)
    ...generateTypePack(sig[0] === "v" ? "" : sig[0]) ]), // The rest of the module is static
    2, 7, // import section
    // (import "e" "f" (func 0 (type 0)))
    1, 1, 101, 1, 102, 0, 0, 7, 5, // export section
    // (export "f" (func 0 (type 0)))
    1, 1, 102, 0, 0);
    // We can compile this wasm module synchronously because it is very small.
    // This accepts an import (at "e.f"), that it reroutes to an export (at "f")
    module = wrapperModuleCache[sig] = new WebAssembly.Module(bytes);
  }
  var instance = new WebAssembly.Instance(module, {
    "e": {
      "f": func
    }
  });
  var wrappedFunc = instance.exports["f"];
  return wrappedFunc;
};

var functionsInTableMap;

var freeTableIndexes = [];

var getEmptyTableSlot = () => {
  // Reuse a free index if there is one, otherwise grow.
  if (freeTableIndexes.length) {
    return freeTableIndexes.pop();
  }
  // Grow the table
  return wasmTable["grow"](1);
};

var updateTableMap = (offset, count) => {
  if (functionsInTableMap) {
    for (var i = offset; i < offset + count; i++) {
      var item = getWasmTableEntry(i);
      // Ignore null values.
      if (item) {
        functionsInTableMap.set(item, i);
      }
    }
  }
};

var getFunctionAddress = func => {
  // First, create the map if this is the first use.
  if (!functionsInTableMap) {
    functionsInTableMap = new WeakMap;
    updateTableMap(0, wasmTable.length);
  }
  return functionsInTableMap.get(func) || 0;
};

var setWasmTableEntry = (idx, func) => {
  /** @suppress {checkTypes} */ wasmTable.set(idx, func);
  // With ABORT_ON_WASM_EXCEPTIONS wasmTable.get is overridden to return wrapped
  // functions so we need to call it here to retrieve the potential wrapper correctly
  // instead of just storing 'func' directly into wasmTableMirror
  /** @suppress {checkTypes} */ wasmTableMirror[idx] = wasmTable.get(idx);
};

/** @param {string=} sig */ var addFunctionInternal = (func, sig) => {
  // Check if the function is already in the table, to ensure each function
  // gets a unique index.
  var rtn = getFunctionAddress(func);
  if (rtn) {
    return rtn;
  }
  // It's not in the table, add it now.
  var ret = getEmptyTableSlot();
  // Set the new value.
  try {
    // Attempting to call this with JS function will cause table.set() to fail
    setWasmTableEntry(ret, func);
  } catch (err) {
    if (!(err instanceof TypeError)) {
      throw err;
    }
    var wrapped = convertJsFunctionToWasm(func, sig);
    setWasmTableEntry(ret, wrapped);
  }
  functionsInTableMap.set(func, ret);
  return ret;
};

var removeFunction = index => {
  functionsInTableMap.delete(getWasmTableEntry(index));
  setWasmTableEntry(index, null);
  freeTableIndexes.push(index);
};

var addFunction = addFunctionInternal;

init_ClassHandle();

init_RegisteredPointer();

// End JS library code
// include: postlibrary.js
// This file is included after the automatically-generated JS library code
// but before the wasm module is created.
{
  // Begin ATMODULES hooks
  if (Module["noExitRuntime"]) noExitRuntime = Module["noExitRuntime"];
  if (Module["print"]) out = Module["print"];
  if (Module["printErr"]) err = Module["printErr"];
  // End ATMODULES hooks
  if (Module["arguments"]) programArgs = Module["arguments"];
  if (Module["thisProgram"]) thisProgram = Module["thisProgram"];
  var preInit = Module["preInit"];
  if (preInit) {
    if (typeof preInit === "function") Module["preInit"] = preInit = [ preInit ];
    // Written as a loop so that preInit functions that themselves add more
    // preInit functions.  Is this actually needed?
    while (preInit.length > 0) {
      preInit.shift()();
    }
  }
}

// Begin runtime exports
Module["addFunction"] = addFunction;

Module["removeFunction"] = removeFunction;

// End runtime exports
// Begin JS library exports
// End JS library exports
// end include: postlibrary.js
// Imports from the Wasm binary.
var ___getTypeName, _malloc, _free, ___trap, __emscripten_stack_restore, __emscripten_stack_alloc, _emscripten_stack_get_current, memory, __indirect_function_table, wasmMemory, wasmTable;

function assignWasmExports(wasmExports) {
  ___getTypeName = wasmExports["K"];
  _malloc = wasmExports["M"];
  _free = wasmExports["N"];
  ___trap = wasmExports["O"];
  __emscripten_stack_restore = wasmExports["P"];
  __emscripten_stack_alloc = wasmExports["Q"];
  _emscripten_stack_get_current = wasmExports["R"];
  memory = wasmMemory = wasmExports["I"];
  __indirect_function_table = wasmTable = wasmExports["L"];
}

var wasmImports = {
  /** @export */ G: __abort_js,
  /** @export */ m: __embind_finalize_value_object,
  /** @export */ A: __embind_register_bigint,
  /** @export */ F: __embind_register_bool,
  /** @export */ o: __embind_register_class,
  /** @export */ n: __embind_register_class_constructor,
  /** @export */ a: __embind_register_class_function,
  /** @export */ E: __embind_register_emval,
  /** @export */ z: __embind_register_enum,
  /** @export */ k: __embind_register_enum_value,
  /** @export */ y: __embind_register_float,
  /** @export */ g: __embind_register_function,
  /** @export */ s: __embind_register_integer,
  /** @export */ q: __embind_register_iterable,
  /** @export */ j: __embind_register_memory_view,
  /** @export */ p: __embind_register_optional,
  /** @export */ D: __embind_register_std_string,
  /** @export */ w: __embind_register_std_wstring,
  /** @export */ t: __embind_register_value_object,
  /** @export */ i: __embind_register_value_object_field,
  /** @export */ C: __embind_register_void,
  /** @export */ v: __emval_array_to_memory_view,
  /** @export */ e: __emval_create_invoker,
  /** @export */ b: __emval_decref,
  /** @export */ r: __emval_equals,
  /** @export */ h: __emval_get_property,
  /** @export */ u: __emval_incref,
  /** @export */ d: __emval_invoke,
  /** @export */ f: __emval_new_cstring,
  /** @export */ x: __emval_new_object,
  /** @export */ c: __emval_run_destructors,
  /** @export */ l: __emval_set_property,
  /** @export */ H: _clock_time_get,
  /** @export */ B: _emscripten_resize_heap
};

// Argument name here must shadow the `wasmExports` global so
// that it is recognised by metadce and minify-import-export-names
// passes.
function applySignatureConversions(wasmExports) {
  var makeWrapper_pp = f => a0 => f(a0) >>> 0;
  var makeWrapper_p = f => () => f() >>> 0;
  var origExports = wasmExports;
  wasmExports = {};
  wasmExports["K"] = makeWrapper_pp(origExports["K"]);
  wasmExports["M"] = makeWrapper_pp(origExports["M"]);
  wasmExports["Q"] = makeWrapper_pp(origExports["Q"]);
  wasmExports["R"] = makeWrapper_p(origExports["R"]);
  Object.setPrototypeOf(wasmExports, origExports);
  return wasmExports;
}

// include: postamble.js
// === Auto-generated postamble setup entry stuff ===
async function run() {
  preRun();
  var setStatus = Module["setStatus"];
  if (setStatus) {
    setStatus("Running...");
    // Yield to the event loop to allow the browser to paint "Running..."
    await new Promise(resolve => setTimeout(resolve, 1));
    // Then we want to clear the status text, but only after the rest of this function runs.
    setTimeout(setStatus, 1, "");
  }
  if (ABORT) return;
  initRuntime();
  Module["onRuntimeInitialized"]?.();
  postRun();
}

var wasmExports;

// In modularize mode the generated code is within a factory function so we
// can use await here (since it's not top-level-await).
wasmExports = await createWasm();

await run();


  return Module;
}

// Export using a UMD style export, or ES6 exports if selected
export default Module;

