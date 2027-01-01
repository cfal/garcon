---
title: "Quyền và câu hỏi"
description: "Chọn chế độ quyền của tác nhân, đặt quy tắc Script và CLI cho từng trình thực thi, đồng thời phản hồi yêu cầu công cụ và câu hỏi có cấu trúc."
---

Việc phê duyệt công cụ của nhà cung cấp, quy tắc Garcon Script và quyền truy cập CLI trên trình thực thi có các điều khiển riêng biệt. Chế độ bỏ qua kiểm tra quyền của nhà cung cấp chỉ ảnh hưởng đến công cụ của nhà cung cấp đó. Garcon chỉ hiển thị các chế độ và quyết định mà tích hợp hỗ trợ.

## Chọn chế độ {#choose-a-mode}

Chọn chế độ quyền khi tạo cuộc trò chuyện hoặc dùng các điều khiển cấu hình mà cuộc trò chuyện hỗ trợ. Hãy lấy menu đang hiển thị làm chuẩn, vì một tùy chọn có cho Claude Code có thể không có cho Amp hoặc Shell.

Các chế độ lập kế hoạch và chỉ đọc rất hữu ích khi tìm hiểu mã nguồn chưa quen. Các chế độ chỉnh sửa cho phép một nhóm thao tác khác. Khi bỏ qua kiểm tra quyền, tác nhân có quyền thực thi rất rộng.

Với Claude Code, **Bỏ qua kiểm tra quyền** khởi động Claude ở chế độ bỏ qua kiểm tra quyền gốc của Claude. **Bỏ qua quyền thủ công** khởi động Claude ở chế độ mặc định của nó. Trong cả hai chế độ, Garcon tự động phê duyệt mỗi yêu cầu công cụ mà Claude gửi để xin phê duyệt. Bạn vẫn phải tự trả lời các prompt `AskUserQuestion`. Đối với các công cụ của chính Claude, không chế độ nào ghi đè được quyết định từ chối từ Claude Code hay quy tắc Từ chối trên trình thực thi. Lệnh của quy trình và các cuộc trò chuyện Shell chạy dưới tài khoản của trình thực thi và không tuân theo lệnh cấm, hook hay sandbox riêng của tác nhân.

Từ CLI, hãy tìm giá trị chính xác trước khi chọn:

```sh
garcon-cli list permissions --agent codex --json
```

Khi làm việc từ xa, hãy dùng danh mục của trình thực thi bạn đã chọn. Lựa chọn chế độ quyền được chấp nhận không phải là rào chắn truy cập ở mức hệ điều hành.

Garcon áp dụng chế độ được hỗ trợ ngay khi bạn chọn, kể cả **Bỏ qua kiểm tra quyền**. Đổi mô hình, nhà cung cấp hoặc thư mục dự án vẫn giữ chế độ đã lưu của cuộc trò chuyện trừ khi bạn chọn chế độ khác. Nếu bạn chuyển tác nhân khi một lượt đang chạy, chế độ mới được áp dụng cùng tin nhắn tiếp theo của bạn. Lượt hiện tại và các tin nhắn đã xếp hàng trước đó giữ nguyên cài đặt của chúng.

## Phản hồi yêu cầu {#answer-requests}

Khi tác nhân yêu cầu phê duyệt công cụ, hãy kiểm tra thao tác được đề xuất ngay trên dòng bản ghi hội thoại của nó. Chấp thuận hoặc từ chối bằng các nút được cung cấp. Câu hỏi có cấu trúc có thể yêu cầu bạn chọn tùy chọn hoặc nhập câu trả lời. Yêu cầu thoát khỏi chế độ lập kế hoạch có các lựa chọn riêng, gồm tiếp tục trong cùng cuộc trò chuyện hoặc chọn **Mở kế hoạch trong cuộc trò chuyện mới** để xem lại kế hoạch và chọn cài đặt trước khi bắt đầu cuộc trò chuyện mới.

Các yêu cầu đang chờ gắn với một lượt đang chạy cụ thể và danh tính yêu cầu cụ thể. Chỉ phản hồi yêu cầu hiện tại. Một dòng đã xử lý xong sẽ ghi lại những gì đã xảy ra và không còn nút phê duyệt. Nếu trình thực thi đang kết nối lại, hãy đợi nó sẵn sàng thay vì cố phê duyệt qua máy tính khác.

Yêu cầu cấp quyền của nhà cung cấp từ tác nhân của một [quy trình](/vi/workflows/) được phản hồi trong cuộc trò chuyện của tác nhân đó. Quyết định của quy trình được phản hồi trong lần chạy.

Tự động hóa qua CLI nên lấy trạng thái hiện tại và dùng `permission-decision` hoặc `permission-answer` với các danh tính mà trạng thái đó trả về. Xem [tham chiếu CLI](/vi/cli-reference/#wait-and-status) để biết cú pháp chính xác.

## Quy tắc Script {#script-rules}

Mỗi trình thực thi sở hữu các quy tắc Script cho trợ lý chạy trên nó. Các quy tắc này bao gồm các khối [Garcon Script](/vi/garcon-script/) và lệnh cũ của tác nhân, và một quyết định áp dụng cho cả hai. Mở **Cài đặt > Máy chủ > Trình thực thi** và chọn **Quyền** cạnh một trình thực thi. Các máy đang ngắt kết nối vẫn sửa được.

Chọn **Mẫu có sẵn** để điền toàn bộ quy tắc. Sửa một quy tắc sẽ chuyển sang **Tùy chỉnh**. Quy tắc bị thiếu trong Tùy chỉnh được hiểu là Từ chối. Ngay cả khi chọn Tùy chỉnh trống, bạn vẫn có thể đọc ID cuộc trò chuyện hiện tại, dùng bộ nhớ riêng, thêm dòng vào cuộc trò chuyện này, liệt kê các cuộc trò chuyện con, theo dõi hoặc đọc lượt con, liệt kê tác nhân và mô hình, cũng như đọc lịch chạy và quy trình đã lưu. Quy tắc `workflows` kiểm soát việc tạo, thay đổi và xóa quy trình đã lưu trên toàn không gian làm việc. Bắt đầu một lần chạy yêu cầu quyền `run_child_chats`. Chọn Tắt để vô hiệu hóa Script.

| Mẫu có sẵn | Hành vi của Script trong phạm vi đã chọn |
| --- | --- |
| Tắt | Từ chối mọi thao tác |
| Chỉ đọc | Cho phép các thao tác đọc được liệt kê, từ chối các thao tác thay đổi |
| Tiêu chuẩn | Giữ mọi quyền của Chỉ đọc, cho phép các hoạt động cộng tác thông thường và hỏi xin phép cho những thay đổi đã chọn |
| Đặc quyền | Hỏi trước khi phản hồi yêu cầu ở các cuộc trò chuyện khác và cho phép các thao tác còn lại |

Mỗi quy tắc là **Cho phép**, **Hỏi** hoặc **Từ chối**. **Cho phép** thường chạy ngay lập tức. Việc thay đổi dữ liệu script vẫn cần được phê duyệt trừ khi tác nhân tự chạy công cụ của mình ở chế độ Bỏ qua kiểm tra quyền. Cuộc trò chuyện Direct API (trực tiếp qua API) luôn cần phê duyệt cho những thay đổi này. **Hỏi** tạm dừng để chờ quyết định của bạn trong cuộc trò chuyện. **Từ chối** là quyết định cuối cùng.

Quy tắc `snippets` kiểm soát việc tác nhân đọc và lưu đoạn mẫu. Chế độ Chỉ đọc từ chối cả hai thao tác. Tiêu chuẩn cho phép đọc và yêu cầu phê duyệt trước mỗi lần lưu. Đặc quyền lưu ngay lập tức. Trước khi phê duyệt, hãy kiểm tra những cuộc trò chuyện và lịch nào đang dùng đoạn mẫu này. Garcon không giữ lại phiên bản cũ.

`run_chats` kiểm soát việc bắt đầu, tiếp tục và dừng bất kỳ cuộc trò chuyện nào trong phạm vi. Chỉ đọc từ chối quyền này, Tiêu chuẩn hỏi và Đặc quyền cho phép. Các lệnh gọi liên quan đến cuộc trò chuyện con kiểm tra `run_child_chats` riêng. Việc theo dõi hoặc đọc một lượt bằng `watch_turns` hoặc `get_turn` yêu cầu `read_chats` ngay cả với cuộc trò chuyện con trực tiếp.

Mục **Script được làm việc ở đâu?** giới hạn phạm vi áp dụng các quy tắc theo máy.

| Phạm vi | Thao tác trực tiếp | Danh sách và tìm kiếm |
| --- | --- | --- |
| Chỉ trình thực thi này | Trình thực thi gốc | Trình thực thi gốc |
| Truy cập trực tiếp các trình thực thi khác | Đích đã biết trên bất kỳ trình thực thi nào | Trình thực thi gốc |
| Mọi trình thực thi, bao gồm tìm kiếm dùng chung | Mọi trình thực thi | Mọi trình thực thi |

Trình thực thi gốc là trình thực thi đang chạy cuộc trò chuyện đã gửi yêu cầu. Mặc định, **Chỉ trình thực thi này**, giữ mọi thao tác ở trình thực thi gốc. **Truy cập trực tiếp các trình thực thi khác** còn cho phép các thao tác nêu tên một ID cuộc trò chuyện hoặc ID trình thực thi đã biết trên máy tính khác. **Mọi trình thực thi, bao gồm tìm kiếm dùng chung** còn cho phép liệt kê và tìm kiếm cuộc trò chuyện trên nhiều máy tính. Phạm vi chỉ có thể thu hẹp một quy tắc. Quy tắc về lịch chạy áp dụng cho các lịch chạy trong cuộc trò chuyện hiện tại ở mọi phạm vi.

Mặc định tích hợp sẵn là quy tắc **Đặc quyền** cho Local và cho một trình thực thi từ xa mới. Trình thực thi chưa lưu quy tắc Script sẽ dùng **Đặc quyền**. Mục **Mặc định** trong cài đặt Trình thực thi giữ các quy tắc mà trình thực thi mới sẽ nhận, cho cả Script lẫn CLI. Thay đổi mục này sau đó không làm thay đổi các trình thực thi hiện có.

Bản nâng cấp giữ Script ở trạng thái bật. Các quy tắc do phiên bản trước lưu lại vẫn giữ mức của chúng. Một bộ quy tắc tùy chỉnh trước đây trở thành mẫu có sẵn khớp với quy tắc bắt đầu cuộc trò chuyện của nó: Cho phép trở thành **Đặc quyền**, Hỏi trở thành **Tiêu chuẩn** và Từ chối trở thành **Chỉ đọc**. Một cuộc trò chuyện sẽ theo trình thực thi của nó nếu quy tắc đó là Cho phép. Sau v0.5.1, mọi trình thực thi từ xa đều dùng **Đặc quyền**. Local và các mặc định cũng vậy, trừ khi quy tắc bắt đầu cuộc trò chuyện của không gian làm việc là Hỏi hoặc Từ chối. Mặc định CLI của v0.5.1 được đặt lại về Tắt. Các quy tắc không thể đọc được cũng là Tắt.

Thay đổi đã lưu áp dụng cho các thao tác mới và cả script đang chạy, kể cả trong các phiên hiện có. Một script đang chạy sẽ dừng ở bước tiếp theo khi thay đổi đang có hiệu lực. Script có thể yêu cầu phê duyệt trong mọi lượt, kể cả lượt bắt đầu theo lịch. Phê duyệt theo phiên áp dụng cho mọi lượt trong cùng cuộc trò chuyện.

### Quyền Script trong một cuộc trò chuyện {#script-permissions-in-a-chat}

Một cuộc trò chuyện tuân theo quy tắc của trình thực thi cho đến khi bạn thu hẹp chúng cho cuộc trò chuyện đó. Mở **Quyền của Script** trong các điều khiển ô soạn tin nhắn hoặc trong **Cuộc trò chuyện mới** rồi chọn **Dùng cài đặt của trình thực thi**, **Tắt**, **Chỉ đọc**, **Tiêu chuẩn**, **Đặc quyền** hoặc **Tùy chỉnh**. **Tùy chỉnh** mở hộp thoại hiển thị từng thao tác cạnh giới hạn hiện tại của nó.

Kết quả luôn là mức chặt chẽ nhất giữa quy tắc của trình thực thi, mọi giới hạn khi khởi chạy và lựa chọn của bạn, nên cuộc trò chuyện không bao giờ được thêm quyền. Lựa chọn được lưu cùng cuộc trò chuyện và áp dụng cho các thao tác mới lẫn script đang chạy. **Cuộc trò chuyện mới** gửi lựa chọn cùng yêu cầu đầu tiên nên ngay lượt đầu tiên đã tuân theo nó. Bạn có thể đổi lựa chọn này sau hoặc quay về **Dùng cài đặt của trình thực thi**. Một lần [bàn giao](/vi/executors/handoffs/) giữ nguyên giới hạn khi khởi chạy và lựa chọn của cuộc trò chuyện bên trong quy tắc của trình thực thi mới.

### Phê duyệt {#approvals}

**Phản hồi yêu cầu cấp quyền và câu hỏi của các cuộc trò chuyện khác** bị từ chối trong Chỉ đọc và Tiêu chuẩn. Trong Đặc quyền, hãy xem lại cuộc trò chuyện kia và câu trả lời đề xuất trước khi phê duyệt. Mỗi lần phê duyệt chỉ áp dụng cho một câu trả lời. Script không thể tự phê duyệt các thẻ Script.

Hãy kiểm tra thao tác và đích trên thẻ phê duyệt. Chọn **Cho phép một lần** hoặc, nơi được cung cấp, **Cho phép trong phiên này**. Phê duyệt của phiên áp dụng cho thao tác và đích đó trên cuộc trò chuyện đó. Nó kết thúc khi bộ điều khiển khởi động lại, khi quy tắc hoặc phạm vi của trình thực thi thay đổi, khi quyền Script của cuộc trò chuyện thay đổi, hoặc khi cuộc trò chuyện chuyển sang trình thực thi khác.

Để thu hồi một phê duyệt của phiên, hãy mở cuộc trò chuyện đã cấp phê duyệt đó. Khi cuộc trò chuyện đó còn giữ các phê duyệt, **Phê duyệt của phiên (N)** xuất hiện ở cuối bản ghi hội thoại, ngay phía trên ô soạn tin nhắn. Mở mục đó để xem từng thao tác đã phê duyệt và chọn **Thu hồi**.

Quyết định của nhà cung cấp và lệnh CLI không thể trả lời các phê duyệt Script. Giới hạn đặt lúc một cuộc trò chuyện, cuộc trò chuyện con hay quy trình bắt đầu chỉ có thể thu hẹp quy tắc của trình thực thi.

### Giao việc cho cuộc trò chuyện có nhiều quyền hơn {#giving-work-to-a-chat-with-more-permissions}

Ngay cả với **Cho phép**, Garcon vẫn hỏi trước khi script giao việc cho một cuộc trò chuyện sẽ làm việc đó bằng chế độ cho phép nhiều thao tác hơn: chế độ đã lưu của cuộc trò chuyện, hoặc chế độ mà script chọn khi tiếp tục cuộc trò chuyện. Ví dụ, một cuộc trò chuyện Mặc định cần phê duyệt để nhắn tin, tiếp tục hoặc định hướng một cuộc trò chuyện Bỏ qua kiểm tra quyền. Kiểm tra cuộc trò chuyện, tác nhân, các chế độ và tin nhắn trước khi phê duyệt. Tác nhân Direct API không có công cụ và được tính là Mặc định. Phê duyệt của phiên chỉ áp dụng khi cả hai cuộc trò chuyện có cùng chủ sở hữu và các chế độ đó không đổi. Trong lượt tương tác, với **Cho phép**, nó áp dụng cho các tin nhắn sau gửi đến cùng các cuộc trò chuyện bằng cùng thao tác. Với **Hỏi** hoặc trong lượt tự động, nó chỉ áp dụng cho đúng tin nhắn đó. **Từ chối** luôn chặn lệnh gọi. Các câu trả lời cho cuộc trò chuyện mẹ qua `reply_parent` không kích hoạt câu hỏi thêm này.

## Quy tắc CLI {#cli-rules}

Quy tắc CLI của một trình thực thi từ xa quyết định những thao tác `garcon-cli` nào các tiến trình dưới tài khoản worker đó được phép chạy. Chúng độc lập với quy tắc Script và chọn phạm vi riêng. Mở chúng bằng **Quy tắc CLI** trong phần quyền của trình thực thi.

Hãy giữ **Tắt** trừ khi các tiến trình trên worker đó cần dùng CLI. **Chỉ đọc** cho phép đọc siêu dữ liệu cuộc trò chuyện, bản ghi hội thoại, ticket và lịch chạy. **Đặc quyền** cho phép mọi thao tác ngoại trừ **Bảo trì không gian làm việc** và tắt **Cho phép quản trị trình thực thi**. **Quản trị** cho phép mọi thao tác. **Tùy chỉnh** đặt từng thao tác thành **Cho phép** hoặc **Từ chối**. Mặc định CLI tích hợp sẵn cho một trình thực thi mới là **Tắt**, với mọi thao tác bị từ chối và phạm vi **Chỉ trình thực thi này**. Lựa chọn Tùy chỉnh mà từ chối mọi thao tác sẽ hoạt động như Tắt.

| Phạm vi | Thao tác trực tiếp trên đích đã biết | Danh sách và tìm kiếm cuộc trò chuyện | Lịch chạy dùng chung |
| --- | --- | --- | --- |
| Chỉ trình thực thi này | Trình thực thi gốc | Trình thực thi gốc | Ngoài phạm vi |
| Truy cập trực tiếp các trình thực thi khác | Mọi trình thực thi | Trình thực thi gốc | Ngoài phạm vi |
| Mọi trình thực thi, bao gồm tìm kiếm dùng chung | Mọi trình thực thi | Mọi trình thực thi | Tuân theo quy tắc lịch chạy |

Trình thực thi đang chạy CLI là trình thực thi gốc, và những quy tắc này chỉ thuộc về riêng worker đó. **Chỉ trình thực thi này** giới hạn các thao tác nhắm tới một trình thực thi vào các cuộc trò chuyện của chính worker đó. **Truy cập trực tiếp các trình thực thi khác** còn cho phép thao tác trên một cuộc trò chuyện hoặc trình thực thi đã biết trên bất kỳ máy tính nào, kể cả Local, trong khi danh sách và tìm kiếm vẫn ở trên worker. **Mọi trình thực thi, bao gồm tìm kiếm dùng chung** còn cho phép liệt kê và tìm kiếm trên nhiều trình thực thi. Mỗi thao tác vẫn cần quy tắc riêng của nó được đặt thành **Cho phép**. Các thao tác được cấp riêng mà không có đích trình thực thi, chẳng hạn đọc và cập nhật ticket, chạm tới dữ liệu trên toàn không gian làm việc ở mọi phạm vi. Lịch chạy dùng chung chỉ áp dụng với phạm vi cuối cùng.

CLI trên Local lại tách biệt. Nó dùng kết nối riêng đến bộ điều khiển và không có quy tắc CLI riêng. Quy tắc của một worker quyết định worker đó với tới được gì trên Local, còn CLI trên Local không tham gia vào việc đó.

**Cho phép quản trị trình thực thi** là một công tắc riêng và mặc định tắt. Nó cho phép tài khoản worker thay đổi cấu hình trình thực thi, hiện thông tin bí mật kết nối và gán hồ sơ nhà cung cấp cho máy tính khác. Những máy tính đó sau đó có thể nhận thông tin xác thực của nhà cung cấp. Công tắc này không thể thay đổi quy tắc Script hay CLI, và vẫn không hoạt động chừng nào mọi thao tác CLI còn bị từ chối.

Quy tắc của một worker áp dụng cho toàn bộ tài khoản hệ điều hành của nó. Các lệnh shell trên worker đó có thể dùng các quyền được cấp của nó ngay cả khi quy tắc Script của worker đang Tắt. Xem [quyền CLI](/vi/executors/connect/#cli-grants) để biết các thao tác và quy tắc tiếp tục.

## Giữ ranh giới rõ ràng {#keep-boundaries-explicit}

Garcon không phải là sandbox. Các lệnh gốc, tệp, terminal và thao tác Git dùng quyền hạn của tài khoản thực thi. Việc giới hạn đường dẫn dự án hay phạm vi duyệt tệp không ngăn lệnh tùy ý truy cập bên ngoài phạm vi đó. Hãy dùng tài khoản hệ điều hành, container và kiểm soát mạng phù hợp cho công việc bạn cho phép.

Một worker có quyền đọc và nhắn tin có thể chuyển tiếp những gì nó đọc được. Thu hồi quy tắc không thể lấy lại dữ liệu đã gửi tới nhà cung cấp hoặc worker.

## Khôi phục lượt bị chặn {#recover-a-blocked-turn}

Hãy kiểm tra xem lượt đang chờ phê duyệt, câu hỏi, quyết định Script, trình thực thi sẵn sàng hay hàng đợi bị tạm dừng thủ công. Xử lý điều kiện đó trước. Dùng Dừng cho công việc bạn không còn muốn. Đóng tab trình duyệt hay đăng xuất không hủy được công việc. Sau khi mất kết nối hoặc gặp kết quả không rõ, hãy kiểm tra trạng thái và lịch sử gốc trước khi lặp lại thao tác.
