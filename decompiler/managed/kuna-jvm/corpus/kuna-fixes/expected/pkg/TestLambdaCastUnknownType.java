package pkg;

import lib.LambdaShape;

public class TestLambdaCastUnknownType {
   static TestLambdaCastUnknownType.Member<LambdaShape> from() {
      return new TestLambdaCastUnknownType.Member<>();
   }

   public static void members() {
      TestLambdaCastUnknownType.Test var0 = (TestLambdaCastUnknownType.Test<LambdaShape>)(var0x -> var0x == null || var0x.isEmpty());
      from().whenNot(var0);
   }

   static class Member<T> {
      TestLambdaCastUnknownType.Member<T> whenNot(TestLambdaCastUnknownType.Test<? super T> var1) {
         return this;
      }
   }

   interface Test<T> {
      boolean test(T var1);
   }
}
