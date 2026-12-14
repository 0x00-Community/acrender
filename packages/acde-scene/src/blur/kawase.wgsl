fn acde_kawase_down(src: texture_2d<f32>, samp: sampler, uv: vec2<f32>, step: vec2<f32>) -> vec4<f32> {
    var sum = textureSample(src, samp, uv) * 4.0;
    sum += textureSample(src, samp, uv - step);
    sum += textureSample(src, samp, uv + step);
    sum += textureSample(src, samp, uv + vec2<f32>(step.x, -step.y));
    sum += textureSample(src, samp, uv - vec2<f32>(step.x, -step.y));
    return sum / 8.0;
}

fn acde_kawase_up(src: texture_2d<f32>, samp: sampler, uv: vec2<f32>, step: vec2<f32>) -> vec4<f32> {
    var sum = textureSample(src, samp, uv + vec2<f32>(-step.x * 2.0, 0.0));
    sum += textureSample(src, samp, uv + vec2<f32>(-step.x, step.y)) * 2.0;
    sum += textureSample(src, samp, uv + vec2<f32>(0.0, step.y * 2.0));
    sum += textureSample(src, samp, uv + vec2<f32>(step.x, step.y)) * 2.0;
    sum += textureSample(src, samp, uv + vec2<f32>(step.x * 2.0, 0.0));
    sum += textureSample(src, samp, uv + vec2<f32>(step.x, -step.y)) * 2.0;
    sum += textureSample(src, samp, uv + vec2<f32>(0.0, -step.y * 2.0));
    sum += textureSample(src, samp, uv + vec2<f32>(-step.x, -step.y)) * 2.0;
    return sum / 12.0;
}
