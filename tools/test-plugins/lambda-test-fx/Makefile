#!/usr/bin/make -f
# Lambda Test FX: a VST3 fixture for Lambda's rack tests. DPF comes from the
# build (nix/test-plugins.nix puts it at ../../dpf).

NAME = LambdaTestFx

FILES_DSP = LambdaTestFx.cpp

include ../../dpf/Makefile.plugins.mk

TARGETS += vst3

all: $(TARGETS)
