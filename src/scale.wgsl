// Eight columns by two rows per invocation. Pack I420 directly into u32s.
@group(0) @binding(0) var picture: texture_2d<f32>;
@group(0) @binding(1) var linear_filter: sampler;
@group(0) @binding(2) var<storage, read_write> planes: array<u32>;
@group(0) @binding(3) var<uniform> size: vec2<u32>;

fn pixel(x:u32, y:u32)->vec3<f32>{
    let uv=(vec2<f32>(f32(x), f32(y))+0.5)/vec2<f32>(size);
    return textureSampleLevel(picture, linear_filter, uv, 0.0).rgb;
}
fn luma(rgb:vec3<f32>)->u32 {
    return u32(16.5+dot(rgb,vec3<f32>(46.5594,156.6288,15.8118)));
}
@compute @workgroup_size(8,8)
fn main(@builtin(global_invocation_id) id:vec3<u32>){
    let x=id.x*8u;
    let y=id.y*2u;
    if x>=size.x || y>=size.y {return;}
    let offset=(y*size.x+x)/4u;
    var u=0u;
    var v=0u;
    for(var part=0u;part<2u;part++){
        var row0=0u;
        var row1=0u;
        for(var pair=0u;pair<2u;pair++){
            let i=part*2u+pair;
            let col=x+2u*i;
            let a=pixel(col,y);
            let b=pixel(col+1u,y);
            let c=pixel(col,y+1u);
            let d=pixel(col+1u,y+1u);
            row0|=(luma(a)|(luma(b)<<8u))<<(16u*pair);
            row1|=(luma(c)|(luma(d)<<8u))<<(16u*pair);
            let mean=(a+b+c+d)*0.25;
            u|=u32(128.5+dot(mean,vec3<f32>(-25.664,-86.336,112.0)))<<(8u*i);
            v|=u32(128.5+dot(mean,vec3<f32>(112.0,-101.73,-10.27)))<<(8u*i);
        }
        planes[offset+part]=row0;
        planes[offset+part+size.x/4u]=row1;
    }
    let area=size.x*size.y;
    let chroma=area/4u+(id.y*size.x+x)/8u;
    planes[chroma]=u;
    planes[chroma+area/16u]=v;
}
