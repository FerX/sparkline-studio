# Version 1 SDK. The host owns all geometry, IDs and document transactions.
import json

def _request(method, **arguments):
    return json.loads(_sparkline(json.dumps({"method": method, **arguments})))

class SparkLine:
    def __init__(self):
        self._next = 0

    def read(self, family, query="", target=None, offset=0, limit=100):
        return _request("read", request={"family": family, "query": query, "target": target,
                                         "offset": offset, "limit": limit})

    def import_svg(self, name, source, x=0, y=0, page=None, layer=None, tolerance_mm=0.0001, width_mm=None, height_mm=None):
        context = self.read_scene()
        if page is None:
            page = context["active_page_id"]
        if layer is None:
            layer = context["active_layer_id"]
        return self.apply([{"kind": "import_svg", "name": name, "source": source, "page": page,
                            "layer": layer, "origin_mm": [x, y], "tolerance_mm": tolerance_mm,
                            "fit_bounds_mm": None if width_mm is None and height_mm is None else
                            {"width_mm": width_mm, "height_mm": height_mm}}])

    def read_scene(self):
        return _request("read_scene")

    def apply(self, steps):
        return _request("apply", steps=steps)

    def _alias(self, kind):
        self._next += 1
        return {"created": f"{kind}_{self._next}"}

    def create_job(self, name, first_page_name, width, height):
        job = self._alias("job")
        page = self._alias("page")
        self.apply([{"kind": "create_job", "name": name, "bind_as": job["created"],
                    "first_page_name": first_page_name, "first_page_size_mm": [width, height],
                    "first_page_bind_as": page["created"]}])
        return {"job": job, "page": page}

    def create_page(self, job, name, width, height, x=0, y=0):
        page = self._alias("page")
        self.apply([{"kind": "create_page", "job": job, "name": name,
                    "size_mm": [width, height], "origin_mm": [x, y], "bind_as": page["created"]}])
        return page

    def activate_page(self, page):
        return self.apply([{"kind": "activate_page", "page": page}])

    def create_layer(self, job, name, color, speed_mm_min, power_percent, mode="Line", enabled=False):
        layer = self._alias("layer")
        self.apply([{"kind": "create_layer", "job": job, "name": name, "color": color,
                    "mode": mode, "speed_mm_min": speed_mm_min, "power_percent": power_percent,
                    "enabled": enabled, "bind_as": layer["created"]}])
        return layer

    def _shape(self, shape, name, x, y, width, height, page, layer, bind_as):
        reference = self._alias("shape") if bind_as is None else {"created": bind_as}
        if page is None or layer is None:
            context = self.read_scene()
            if page is None:
                page = context["active_page_id"]
            if layer is None:
                layer = context["active_layer_id"]
        self.apply([{"kind": "create_shape", "shape": shape, "name": name,
                    "page": page, "layer": layer, "origin_mm": [x, y],
                    "size_mm": [width, height], "bind_as": reference["created"]}])
        return reference

    def rectangle(self, name, x, y, width, height, page=None, layer=None, bind_as=None):
        return self._shape("rectangle", name, x, y, width, height, page, layer, bind_as)

    def ellipse(self, name, x, y, width, height, page=None, layer=None, bind_as=None):
        return self._shape("ellipse", name, x, y, width, height, page, layer, bind_as)

    def _shapes(self, shape, items, page, layer):
        if not items:
            raise ValueError("Provide at least one shape row")
        if page is None or layer is None:
            context = self.read_scene()
            if page is None:
                page = context["active_page_id"]
            if layer is None:
                layer = context["active_layer_id"]
        steps = []
        references = []
        for item in items:
            if len(item) != 5:
                raise ValueError("Each shape row requires exactly name,x,y,width,height")
            reference = self._alias("shape")
            steps.append({"kind": "create_shape", "shape": shape, "name": item["name"],
                          "page": page, "layer": layer, "origin_mm": [item["x"], item["y"]],
                          "size_mm": [item["width"], item["height"]], "bind_as": reference["created"]})
            references.append(reference)
        self.apply(steps)
        return references

    def rectangles(self, items, page=None, layer=None):
        return self._shapes("rectangle", items, page, layer)

    def ellipses(self, items, page=None, layer=None):
        return self._shapes("ellipse", items, page, layer)

    def translate(self, objects, dx, dy):
        return self.apply([{"kind": "translate_artwork", "objects": objects,
                            "delta_mm": [dx, dy]}])

app = SparkLine()
